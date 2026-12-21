//! Native Windows APIs for service control, scheduled tasks and ACLs.
//!
//! The installer used to shell out to `scm-cli`, `task-cli` and
//! `acl-cli`. An unsigned installer spawning those three LOLBins to
//! create a SYSTEM task + auto-start service is exactly the shape ML
//! antivirus models flag (Microsoft Wacatac.B!ml, Ikarus Trojan.Win64.Spy,
//! Google/Trapmine generic ML on the 1.1.0 build). Doing the same work
//! through the documented SCM / Task Scheduler COM / security APIs keeps
//! behaviour identical without the suspicious child processes.

use windows::core::{BSTR, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, VARIANT_BOOL};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
};
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::Security::Authorization::{ConvertStringSidToSidW, SetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    AddAccessAllowedAceEx, InitializeAcl, ACE_FLAGS, ACE_REVISION, ACL, DACL_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSID,
};
use windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, DeleteService, OpenSCManagerW,
    OpenServiceW, QueryServiceConfigW, QueryServiceStatusEx, StartServiceW, SC_HANDLE,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
    SERVICE_CONTROL_STOP, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, ENUM_SERVICE_TYPE,
    SERVICE_ERROR, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS,
    SERVICE_STATUS_PROCESS, SERVICE_STOP,
};
use windows::Win32::System::TaskScheduler::{
    IBootTrigger, IExecAction, ILogonTrigger, IRegisteredTask, ITaskService, ITimeTrigger,
    TaskScheduler, TASK_ACTION_EXEC, TASK_CREATE_OR_UPDATE, TASK_INSTANCES_IGNORE_NEW,
    TASK_LOGON_GROUP, TASK_LOGON_SERVICE_ACCOUNT, TASK_RUNLEVEL_HIGHEST, TASK_RUNLEVEL_LUA,
    TASK_TRIGGER_BOOT, TASK_TRIGGER_LOGON, TASK_TRIGGER_TIME,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------- Service Control Manager ----------

struct ScHandle(SC_HANDLE);
impl Drop for ScHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn open_service(name: &str, access: u32) -> Option<ScHandle> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
        let scm = ScHandle(scm);
        let w = wide(name);
        let svc = OpenServiceW(scm.0, PCWSTR(w.as_ptr()), access).ok()?;
        Some(ScHandle(svc))
    }
}

pub fn service_exists(name: &str) -> bool {
    open_service(name, SERVICE_QUERY_STATUS).is_some()
}

pub fn service_running(name: &str) -> bool {
    let Some(svc) = open_service(name, SERVICE_QUERY_STATUS) else {
        return false;
    };
    unsafe {
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0u32;
        let buf = std::slice::from_raw_parts_mut(
            &mut status as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        );
        QueryServiceStatusEx(svc.0, SC_STATUS_PROCESS_INFO, Some(buf), &mut needed).is_ok()
            && status.dwCurrentState == SERVICE_RUNNING
    }
}

pub fn service_set_auto_start(name: &str) -> bool {
    let Some(svc) = open_service(name, SERVICE_CHANGE_CONFIG) else {
        return false;
    };
    unsafe {
        ChangeServiceConfigW(
            svc.0,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_AUTO_START,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
        .is_ok()
    }
}

pub fn service_start(name: &str) -> bool {
    service_start_detailed(name).is_ok()
}

/// Win32 error code inside a windows-crate error (HRESULT_FROM_WIN32
/// packs it in the low 16 bits), for setup.log: "service failed to
/// start" alone is not diagnosable, 1053/1069/2/5 are.
fn win32_code(e: &windows::core::Error) -> u32 {
    (e.code().0 as u32) & 0xFFFF
}

pub fn service_start_detailed(name: &str) -> Result<(), String> {
    let Some(svc) = open_service(name, SERVICE_START) else {
        return Err("open service for start failed".into());
    };
    unsafe {
        StartServiceW(svc.0, None)
            .map_err(|e| format!("StartService win32_error={} ({e})", win32_code(&e)))
    }
}

/// Everything setup.log needs to explain a service that will not start:
/// registration (ImagePath/account/start type) plus live status and the
/// exit codes SCM recorded for the last run.
#[derive(Debug, Default)]
pub struct ServiceDiag {
    pub exists: bool,
    pub state: u32,
    pub win32_exit_code: u32,
    pub service_specific_exit_code: u32,
    pub pid: u32,
    pub image_path: String,
    pub account: String,
    pub start_type: u32,
    pub service_type: u32,
    pub error_control: u32,
}

impl ServiceDiag {
    pub fn summary(&self) -> String {
        format!(
            "exists={} state={}({}) pid={} win32_exit={} service_exit={} image_path={:?} account={:?} start_type={} service_type={} error_control={}",
            self.exists,
            crate::repair::service_state_name(self.state),
            self.state,
            self.pid,
            self.win32_exit_code,
            self.service_specific_exit_code,
            self.image_path,
            self.account,
            self.start_type,
            self.service_type,
            self.error_control,
        )
    }
}

pub fn service_diag(name: &str) -> ServiceDiag {
    let mut diag = ServiceDiag::default();
    let Some(svc) = open_service(name, SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG) else {
        return diag;
    };
    diag.exists = true;
    unsafe {
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0u32;
        let buf = std::slice::from_raw_parts_mut(
            &mut status as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>(),
        );
        if QueryServiceStatusEx(svc.0, SC_STATUS_PROCESS_INFO, Some(buf), &mut needed).is_ok() {
            diag.state = status.dwCurrentState.0;
            diag.win32_exit_code = status.dwWin32ExitCode;
            diag.service_specific_exit_code = status.dwServiceSpecificExitCode;
            diag.pid = status.dwProcessId;
        }
        // QueryServiceConfigW: first call sizes the buffer.
        let mut needed = 0u32;
        let _ = QueryServiceConfigW(svc.0, None, 0, &mut needed);
        if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            let config = buf.as_mut_ptr()
                as *mut windows::Win32::System::Services::QUERY_SERVICE_CONFIGW;
            if QueryServiceConfigW(svc.0, Some(config), needed, &mut needed).is_ok() {
                let config = &*config;
                diag.service_type = config.dwServiceType.0;
                diag.start_type = config.dwStartType.0;
                diag.error_control = config.dwErrorControl.0;
                diag.image_path = config.lpBinaryPathName.to_string().unwrap_or_default();
                diag.account = config.lpServiceStartName.to_string().unwrap_or_default();
            }
        }
    }
    diag
}

/// Delete the service registration entirely (caller stops it first and
/// waits for it to disappear; SCM keeps it "marked for deletion" while
/// handles/processes linger). Used to re-register cleanly from the
/// canonical exe instead of trusting a stale/broken registration.
pub fn service_delete(name: &str) -> Result<(), String> {
    const DELETE_ACCESS: u32 = 0x0001_0000;
    let Some(svc) = open_service(name, DELETE_ACCESS) else {
        return Err("open service for delete failed".into());
    };
    unsafe {
        DeleteService(svc.0)
            .map_err(|e| format!("DeleteService win32_error={} ({e})", win32_code(&e)))
    }
}

/// Rewrite ImagePath + account + auto-start in place. Fallback when the
/// registration cannot be deleted/recreated (marked-for-deletion limbo)
/// or `--install-service` left a stale path behind.
pub fn service_set_image_path(name: &str, image_path: &str, account: &str) -> Result<(), String> {
    let Some(svc) = open_service(name, SERVICE_CHANGE_CONFIG) else {
        return Err("open service for config change failed".into());
    };
    let path_w = wide(image_path);
    let account_w = wide(account);
    unsafe {
        ChangeServiceConfigW(
            svc.0,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_AUTO_START,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR(account_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
        )
        .map_err(|e| format!("ChangeServiceConfig win32_error={} ({e})", win32_code(&e)))
    }
}

pub fn service_stop(name: &str) -> bool {
    let Some(svc) = open_service(name, SERVICE_STOP) else {
        return false;
    };
    unsafe {
        let mut status = SERVICE_STATUS::default();
        ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status).is_ok()
    }
}

// ---------- Task Scheduler (COM) ----------

struct ComGuard;
impl ComGuard {
    fn init() -> Result<Self, String> {
        unsafe {
            // S_FALSE (already initialised on this thread) is fine.
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_err() {
                return Err(format!("CoInitializeEx failed: {hr:?}"));
            }
        }
        Ok(Self)
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn task_service() -> Result<ITaskService, String> {
    unsafe {
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("TaskScheduler COM: {e}"))?;
        svc.Connect(
            &VARIANT::default(),
            &VARIANT::default(),
            &VARIANT::default(),
            &VARIANT::default(),
        )
        .map_err(|e| format!("TaskScheduler Connect: {e}"))?;
        Ok(svc)
    }
}

#[derive(Clone, Copy)]
enum Principal {
    /// SYSTEM service account, highest run level.
    System,
    /// BUILTIN\Users group, least privilege (LUA), interactive logon.
    UsersGroup,
}

enum Trigger {
    EveryMinutes(u32),
    Boot { delay: String },
    Logon { delay: String },
}

struct TaskSpec<'a> {
    name: &'a str,
    exe: &'a str,
    args: &'a str,
    author: &'a str,
    description: &'a str,
    principal: Principal,
    trigger: Trigger,
    /// ISO8601 duration; "PT0S" = no limit (resident agents).
    execution_limit: String,
    restart_on_failure: bool,
}

fn register_task(spec: &TaskSpec<'_>) -> Result<(), String> {
    let _com = ComGuard::init()?;
    unsafe {
        let svc = task_service()?;
        let folder = svc
            .GetFolder(&BSTR::from("\\"))
            .map_err(|e| format!("GetFolder: {e}"))?;
        let def = svc.NewTask(0).map_err(|e| format!("NewTask: {e}"))?;

        let info = def
            .RegistrationInfo()
            .map_err(|e| format!("RegistrationInfo: {e}"))?;
        let _ = info.SetAuthor(&BSTR::from(spec.author));
        let _ = info.SetDescription(&BSTR::from(spec.description));

        let principal = def.Principal().map_err(|e| format!("Principal: {e}"))?;
        match spec.principal {
            Principal::System => {
                principal
                    .SetUserId(&BSTR::from("SYSTEM"))
                    .map_err(|e| format!("SetUserId: {e}"))?;
                principal
                    .SetLogonType(TASK_LOGON_SERVICE_ACCOUNT)
                    .map_err(|e| format!("SetLogonType: {e}"))?;
                principal
                    .SetRunLevel(TASK_RUNLEVEL_HIGHEST)
                    .map_err(|e| format!("SetRunLevel: {e}"))?;
            }
            Principal::UsersGroup => {
                // Any interactive user, least privilege: the input agent
                // must run in the user's session (raw input / second
                // cursor), never elevated.
                principal
                    .SetGroupId(&BSTR::from(r"BUILTIN\Users"))
                    .map_err(|e| format!("SetGroupId: {e}"))?;
                principal
                    .SetLogonType(TASK_LOGON_GROUP)
                    .map_err(|e| format!("SetLogonType: {e}"))?;
                principal
                    .SetRunLevel(TASK_RUNLEVEL_LUA)
                    .map_err(|e| format!("SetRunLevel: {e}"))?;
            }
        }

        let settings = def.Settings().map_err(|e| format!("Settings: {e}"))?;
        let _ = settings.SetEnabled(VARIANT_BOOL(-1));
        let _ = settings.SetAllowDemandStart(VARIANT_BOOL(-1));
        // IgnoreNew: a second trigger/start while an instance runs is a
        // no-op — this is the anti-duplicate guard for resident agents.
        let _ = settings.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW);
        let _ = settings.SetExecutionTimeLimit(&BSTR::from(spec.execution_limit.as_str()));
        let _ = settings.SetStartWhenAvailable(VARIANT_BOOL(-1));
        let _ = settings.SetDisallowStartIfOnBatteries(VARIANT_BOOL(0));
        let _ = settings.SetStopIfGoingOnBatteries(VARIANT_BOOL(0));
        if spec.restart_on_failure {
            let _ = settings.SetRestartInterval(&BSTR::from("PT1M"));
            let _ = settings.SetRestartCount(999);
        }

        let triggers = def.Triggers().map_err(|e| format!("Triggers: {e}"))?;
        match spec.trigger {
            Trigger::EveryMinutes(minutes) => {
                let trigger = triggers
                    .Create(TASK_TRIGGER_TIME)
                    .map_err(|e| format!("Triggers.Create: {e}"))?;
                let time_trigger: ITimeTrigger = windows::core::Interface::cast(&trigger)
                    .map_err(|e| format!("ITimeTrigger cast: {e}"))?;
                time_trigger
                    .SetStartBoundary(&BSTR::from("2026-01-01T00:00:00"))
                    .map_err(|e| format!("SetStartBoundary: {e}"))?;
                let repetition = time_trigger
                    .Repetition()
                    .map_err(|e| format!("Repetition: {e}"))?;
                repetition
                    .SetInterval(&BSTR::from(format!("PT{minutes}M").as_str()))
                    .map_err(|e| format!("SetInterval: {e}"))?;
                // Empty duration = repeat indefinitely.
                let _ = repetition.SetDuration(&BSTR::from(""));
                let _ = repetition.SetStopAtDurationEnd(VARIANT_BOOL(0));
            }
            Trigger::Boot { ref delay } => {
                let trigger = triggers
                    .Create(TASK_TRIGGER_BOOT)
                    .map_err(|e| format!("Triggers.Create: {e}"))?;
                let boot: IBootTrigger = windows::core::Interface::cast(&trigger)
                    .map_err(|e| format!("IBootTrigger cast: {e}"))?;
                boot.SetDelay(&BSTR::from(delay.as_str()))
                    .map_err(|e| format!("SetDelay: {e}"))?;
            }
            Trigger::Logon { ref delay } => {
                let trigger = triggers
                    .Create(TASK_TRIGGER_LOGON)
                    .map_err(|e| format!("Triggers.Create: {e}"))?;
                let logon: ILogonTrigger = windows::core::Interface::cast(&trigger)
                    .map_err(|e| format!("ILogonTrigger cast: {e}"))?;
                // No UserId set = any user logging on.
                logon
                    .SetDelay(&BSTR::from(delay.as_str()))
                    .map_err(|e| format!("SetDelay: {e}"))?;
            }
        }

        let actions = def.Actions().map_err(|e| format!("Actions: {e}"))?;
        let action = actions
            .Create(TASK_ACTION_EXEC)
            .map_err(|e| format!("Actions.Create: {e}"))?;
        let exec: IExecAction = windows::core::Interface::cast(&action)
            .map_err(|e| format!("IExecAction cast: {e}"))?;
        exec.SetPath(&BSTR::from(spec.exe))
            .map_err(|e| format!("SetPath: {e}"))?;
        exec.SetArguments(&BSTR::from(spec.args))
            .map_err(|e| format!("SetArguments: {e}"))?;
        if let Some(dir) = std::path::Path::new(spec.exe).parent() {
            let _ = exec.SetWorkingDirectory(&BSTR::from(dir.to_string_lossy().as_ref()));
        }

        let (user, logon_type) = match spec.principal {
            Principal::System => (
                VARIANT::from(BSTR::from("SYSTEM")),
                TASK_LOGON_SERVICE_ACCOUNT,
            ),
            Principal::UsersGroup => (VARIANT::default(), TASK_LOGON_GROUP),
        };
        folder
            .RegisterTaskDefinition(
                &BSTR::from(spec.name),
                &def,
                TASK_CREATE_OR_UPDATE.0,
                &user,
                &VARIANT::default(),
                logon_type,
                &VARIANT::default(),
            )
            .map_err(|e| format!("RegisterTaskDefinition: {e}"))?;
        Ok(())
    }
}

/// Create (or replace) a SYSTEM task running `exe args` every
/// `interval_minutes`, with a human-readable author/description so the
/// task is transparent in Task Scheduler.
pub fn create_minute_task(
    name: &str,
    exe: &str,
    args: &str,
    interval_minutes: u32,
    author: &str,
    description: &str,
) -> Result<(), String> {
    register_task(&TaskSpec {
        name,
        exe,
        args,
        author,
        description,
        principal: Principal::System,
        trigger: Trigger::EveryMinutes(interval_minutes),
        execution_limit: "PT2M".into(),
        restart_on_failure: false,
    })
}

/// Resident heartbeat/presence agent: SYSTEM, boot trigger, no execution
/// limit, restart on failure, IgnoreNew against duplicates.
pub fn create_boot_task(
    name: &str,
    exe: &str,
    args: &str,
    delay: &str,
    execution_limit: &str,
    author: &str,
    description: &str,
) -> Result<(), String> {
    register_task(&TaskSpec {
        name,
        exe,
        args,
        author,
        description,
        principal: Principal::System,
        trigger: Trigger::Boot { delay: delay.to_owned() },
        execution_limit: execution_limit.to_owned(),
        restart_on_failure: true,
    })
}

/// Dual-input agent: BUILTIN\Users interactive logon, least privilege,
/// resident (no execution limit), restart on failure.
pub fn create_logon_task_users(
    name: &str,
    exe: &str,
    args: &str,
    author: &str,
    description: &str,
) -> Result<(), String> {
    register_task(&TaskSpec {
        name,
        exe,
        args,
        author,
        description,
        principal: Principal::UsersGroup,
        trigger: Trigger::Logon { delay: "PT10S".into() },
        execution_limit: "PT0S".into(),
        restart_on_failure: true,
    })
}

pub fn stop_task(name: &str) {
    let Ok(_com) = ComGuard::init() else { return };
    unsafe {
        if let Ok(svc) = task_service() {
            if let Ok(folder) = svc.GetFolder(&BSTR::from("\\")) {
                if let Ok(task) = folder.GetTask(&BSTR::from(name)) {
                    let _ = task.Stop(0);
                }
            }
        }
    }
}

pub fn task_exists(name: &str) -> bool {
    let Ok(_com) = ComGuard::init() else {
        return false;
    };
    unsafe {
        task_service()
            .and_then(|svc| svc.GetFolder(&BSTR::from("\\")).map_err(|e| e.to_string()))
            .map(|folder| folder.GetTask(&BSTR::from(name)).is_ok())
            .unwrap_or(false)
    }
}

pub fn run_task(name: &str) -> Result<(), String> {
    let _com = ComGuard::init()?;
    unsafe {
        let svc = task_service()?;
        let folder = svc
            .GetFolder(&BSTR::from("\\"))
            .map_err(|e| format!("GetFolder: {e}"))?;
        let task: IRegisteredTask = folder
            .GetTask(&BSTR::from(name))
            .map_err(|e| format!("GetTask: {e}"))?;
        task.Run(&VARIANT::default())
            .map_err(|e| format!("Task Run: {e}"))?;
        Ok(())
    }
}

pub fn delete_task(name: &str) {
    let Ok(_com) = ComGuard::init() else { return };
    unsafe {
        if let Ok(svc) = task_service() {
            if let Ok(folder) = svc.GetFolder(&BSTR::from("\\")) {
                let _ = folder.DeleteTask(&BSTR::from(name), 0);
            }
        }
    }
}

// ---------- ACLs ----------

const SID_SYSTEM: &str = "S-1-5-18";
const SID_ADMINS: &str = "S-1-5-32-544";
const SID_USERS: &str = "S-1-5-32-545";

/// Set a protected DACL with exactly `aces` = (SID string, access mask).
/// Inheritance flags (OI)(CI) only when `inherit` is set (directories).
fn set_acl(path: &str, inherit: bool, aces: &[(&str, u32)]) -> bool {
    unsafe {
        let mut sids: Vec<PSID> = Vec::new();
        for (sid_str, _) in aces {
            let w = wide(sid_str);
            let mut sid = PSID::default();
            if ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut sid).is_err() {
                for s in sids {
                    let _ = LocalFree(HLOCAL(s.0));
                }
                return false;
            }
            sids.push(sid);
        }
        // ACL header + ACEs (header + mask + SID). 1024 bytes is ample
        // for the handful of ACEs used here.
        let mut acl_buf = vec![0u8; 1024];
        let acl = acl_buf.as_mut_ptr() as *mut ACL;
        let mut ok = InitializeAcl(acl, acl_buf.len() as u32, ACE_REVISION(2)).is_ok();
        // OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        let flags = ACE_FLAGS(if inherit { 0x01 | 0x02 } else { 0 });
        if ok {
            for (sid, (_, mask)) in sids.iter().zip(aces.iter()) {
                ok = AddAccessAllowedAceEx(acl, ACE_REVISION(2), flags, *mask, *sid).is_ok();
                if !ok {
                    break;
                }
            }
        }
        if ok {
            let w = wide(path);
            ok = SetNamedSecurityInfoW(
                PCWSTR(w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            )
            .is_ok();
        }
        for s in sids {
            let _ = LocalFree(HLOCAL(s.0));
        }
        ok
    }
}

/// SYSTEM + Administrators full control, nothing else. Equivalent of the
/// old `acl-cli <path> /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F
/// *S-1-5-32-544:(OI)(CI)F` (inheritance flags only for directories).
pub fn restrict_acl(path: &str, inherit: bool) -> bool {
    set_acl(
        path,
        inherit,
        &[(SID_SYSTEM, FILE_ALL_ACCESS.0), (SID_ADMINS, FILE_ALL_ACCESS.0)],
    )
}

/// ProgramData\Remote directory: SYSTEM/Admins full, BUILTIN\Users
/// read+execute (inherited) so the logon-session input agent can traverse
/// the directory and execute its exe. Files with secrets (device.json)
/// keep their own protected SYSTEM/Admins-only DACL, so directory RX
/// does not expose them; input.json gets its own tighter DACL below.
pub fn acl_agent_dir(path: &str) -> bool {
    set_acl(
        path,
        true,
        &[
            (SID_SYSTEM, FILE_ALL_ACCESS.0),
            (SID_ADMINS, FILE_ALL_ACCESS.0),
            (SID_USERS, FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0),
        ],
    )
}

/// input.json: SYSTEM/Admins full + read for exactly one principal —
/// the SID of the user logged on at install time when known, else
/// BUILTIN\Users as a documented fallback (multi-user machines where the
/// console user could not be determined).
pub fn acl_input_config(path: &str, user_sid: Option<&str>) -> bool {
    let reader = user_sid.unwrap_or(SID_USERS);
    set_acl(
        path,
        false,
        &[
            (SID_SYSTEM, FILE_ALL_ACCESS.0),
            (SID_ADMINS, FILE_ALL_ACCESS.0),
            (reader, FILE_GENERIC_READ.0),
        ],
    )
}

/// input-active flag file: SYSTEM/Admins full + read/write for the
/// console user (or BUILTIN\Users fallback). Pre-created by the
/// installer because Users have no write access to the directory
/// itself; the input agent rewrites/touches it while a session is live
/// and must not delete it (it could not recreate it).
pub fn acl_user_write(path: &str, user_sid: Option<&str>) -> bool {
    let writer = user_sid.unwrap_or(SID_USERS);
    set_acl(
        path,
        false,
        &[
            (SID_SYSTEM, FILE_ALL_ACCESS.0),
            (SID_ADMINS, FILE_ALL_ACCESS.0),
            (writer, FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0),
        ],
    )
}

/// SID string of the user on the active console session (the person who
/// will actually log on and run the input agent), even when the installer
/// itself runs elevated as a different admin. None if nobody is logged on
/// to the console or the token cannot be read.
pub fn active_console_user_sid() -> Option<String> {
    unsafe {
        let session = WTSGetActiveConsoleSessionId();
        if session == 0xFFFF_FFFF {
            return None;
        }
        let mut token = HANDLE::default();
        WTSQueryUserToken(session, &mut token).ok()?;
        let result = (|| {
            let mut needed = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
            if needed == 0 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                needed,
                &mut needed,
            )
            .ok()?;
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut sid_str = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut sid_str).ok()?;
            let text = sid_str.to_string().ok();
            let _ = LocalFree(HLOCAL(sid_str.0 as *mut core::ffi::c_void));
            text
        })();
        let _ = CloseHandle(token);
        // TOKEN_QUERY is implicit in the WTS token; keep the import used
        // on all feature combinations.
        let _ = TOKEN_QUERY;
        result
    }
}

// ---------- Processes / connections (updater session checks) ----------

fn process_image_basename(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(
            path.rsplit(['\\', '/'])
                .next()
                .unwrap_or(&path)
                .to_ascii_lowercase(),
        )
    }
}

/// PIDs of running processes whose image basename matches (case-insens.).
pub fn process_pids_by_name(name: &str) -> Vec<u32> {
    let wanted = name.to_ascii_lowercase();
    let mut out = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let exe = String::from_utf16_lossy(
                    &entry.szExeFile[..entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len())],
                );
                if exe.to_ascii_lowercase() == wanted {
                    out.push(entry.th32ProcessID);
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    out
}

pub fn process_running(name: &str) -> bool {
    !process_pids_by_name(name).is_empty()
}

/// Terminate every process with this image basename except ourselves.
/// Returns how many were signalled. Used to stop the input agent before
/// replacing its exe during an update (its logon task restarts it).
pub fn kill_processes_by_name(name: &str) -> usize {
    let me = std::process::id();
    let mut killed = 0;
    for pid in process_pids_by_name(name) {
        if pid == me {
            continue;
        }
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if TerminateProcess(handle, 0).is_ok() {
                    killed += 1;
                }
                let _ = CloseHandle(handle);
            }
        }
    }
    killed
}

/// True if `exe_name` currently holds an ESTABLISHED TCP connection to
/// one of `remote_ports`. For RustDesk (21116 rendezvous / 21117 relay /
/// 21118-21119 websocket variants) this is the best local signal that a
/// remote session may be live, so the updater defers instead of applying
/// mid-session. Limitation: an idle-but-registered RustDesk also keeps a
/// rendezvous connection on some builds, which only ever *defers* an
/// update to the next boot/check — it never forces one through.
pub fn has_established_tcp_to_ports(exe_name: &str, remote_ports: &[u16]) -> bool {
    const MIB_TCP_STATE_ESTAB: u32 = 5;
    unsafe {
        let mut size = 0u32;
        // First call sizes the table (ERROR_INSUFFICIENT_BUFFER expected).
        let _ = GetExtendedTcpTable(
            None,
            &mut size,
            false,
            2, // AF_INET
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if size == 0 {
            return false;
        }
        let mut buf = vec![0u8; size as usize];
        if GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            &mut size,
            false,
            2,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        ) != 0
        {
            return false;
        }
        let count = *(buf.as_ptr() as *const u32) as usize;
        let rows = buf
            .as_ptr()
            .add(std::mem::size_of::<u32>())
            as *const MIB_TCPROW_OWNER_PID;
        for i in 0..count {
            let row = &*rows.add(i);
            if row.dwState != MIB_TCP_STATE_ESTAB {
                continue;
            }
            // dwRemotePort is network byte order in the low 16 bits.
            let port = u16::from_be((row.dwRemotePort & 0xFFFF) as u16);
            if !remote_ports.contains(&port) {
                continue;
            }
            if process_image_basename(row.dwOwningPid)
                .map(|n| n == exe_name.to_ascii_lowercase())
                .unwrap_or(false)
            {
                return true;
            }
        }
        false
    }
}

/// Acquire a named mutex for the process lifetime (handle intentionally
/// leaked). Returns false if another process already holds it — the
/// single-instance guard for the resident agent loop. Callers that are
/// replacing a previous instance should retry for a few seconds while
/// the old process exits.
pub fn acquire_single_instance_mutex(name: &str) -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    unsafe {
        let w = wide(name);
        match CreateMutexW(None, false, PCWSTR(w.as_ptr())) {
            Ok(_handle) => GetLastError() != ERROR_ALREADY_EXISTS,
            Err(_) => false,
        }
    }
}
