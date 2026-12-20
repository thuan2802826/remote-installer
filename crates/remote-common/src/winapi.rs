//! Native Windows APIs for service control, scheduled tasks and ACLs.
//!
//! The installer used to shell out to `scm-cli`, `task-cli` and
//! `acl-cli`. An unsigned installer spawning those three LOLBins to
//! create a SYSTEM task + auto-start service is exactly the shape ML
//! antivirus models flag (Microsoft Wacatac.B!ml, Ikarus Trojan.Win64.Spy,
//! Google/Trapmine generic ML on the 1.1.0 build). Doing the same work
//! through the documented SCM / Task Scheduler COM / security APIs keeps
//! behaviour identical without the suspicious child processes.

use windows::core::{BSTR, PCWSTR, VARIANT};
use windows::Win32::Foundation::{LocalFree, HLOCAL, VARIANT_BOOL};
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
    ChangeServiceConfigW, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
    QueryServiceStatusEx, StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO,
    SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONTROL_STOP, SERVICE_NO_CHANGE,
    ENUM_SERVICE_TYPE, SERVICE_ERROR, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_STATUS, SERVICE_STATUS_PROCESS,
    SERVICE_STOP,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, IRegisteredTask, ITaskService, ITimeTrigger, TaskScheduler, TASK_ACTION_EXEC,
    TASK_CREATE_OR_UPDATE, TASK_INSTANCES_IGNORE_NEW, TASK_LOGON_SERVICE_ACCOUNT,
    TASK_RUNLEVEL_HIGHEST, TASK_TRIGGER_TIME,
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
    let Some(svc) = open_service(name, SERVICE_START) else {
        return false;
    };
    unsafe { StartServiceW(svc.0, None).is_ok() }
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
        let _ = info.SetAuthor(&BSTR::from(author));
        let _ = info.SetDescription(&BSTR::from(description));

        let principal = def.Principal().map_err(|e| format!("Principal: {e}"))?;
        principal
            .SetUserId(&BSTR::from("SYSTEM"))
            .map_err(|e| format!("SetUserId: {e}"))?;
        principal
            .SetLogonType(TASK_LOGON_SERVICE_ACCOUNT)
            .map_err(|e| format!("SetLogonType: {e}"))?;
        principal
            .SetRunLevel(TASK_RUNLEVEL_HIGHEST)
            .map_err(|e| format!("SetRunLevel: {e}"))?;

        let settings = def.Settings().map_err(|e| format!("Settings: {e}"))?;
        let _ = settings.SetEnabled(VARIANT_BOOL(-1));
        let _ = settings.SetAllowDemandStart(VARIANT_BOOL(-1));
        let _ = settings.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW);
        let _ = settings.SetExecutionTimeLimit(&BSTR::from("PT2M"));
        let _ = settings.SetStartWhenAvailable(VARIANT_BOOL(-1));

        let triggers = def.Triggers().map_err(|e| format!("Triggers: {e}"))?;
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
            .SetInterval(&BSTR::from(format!("PT{interval_minutes}M").as_str()))
            .map_err(|e| format!("SetInterval: {e}"))?;
        // Empty duration = repeat indefinitely.
        let _ = repetition.SetDuration(&BSTR::from(""));
        let _ = repetition.SetStopAtDurationEnd(VARIANT_BOOL(0));

        let actions = def.Actions().map_err(|e| format!("Actions: {e}"))?;
        let action = actions
            .Create(TASK_ACTION_EXEC)
            .map_err(|e| format!("Actions.Create: {e}"))?;
        let exec: IExecAction = windows::core::Interface::cast(&action)
            .map_err(|e| format!("IExecAction cast: {e}"))?;
        exec.SetPath(&BSTR::from(exe))
            .map_err(|e| format!("SetPath: {e}"))?;
        exec.SetArguments(&BSTR::from(args))
            .map_err(|e| format!("SetArguments: {e}"))?;
        if let Some(dir) = std::path::Path::new(exe).parent() {
            let _ = exec.SetWorkingDirectory(&BSTR::from(dir.to_string_lossy().as_ref()));
        }

        folder
            .RegisterTaskDefinition(
                &BSTR::from(name),
                &def,
                TASK_CREATE_OR_UPDATE.0,
                &VARIANT::from(BSTR::from("SYSTEM")),
                &VARIANT::default(),
                TASK_LOGON_SERVICE_ACCOUNT,
                &VARIANT::default(),
            )
            .map_err(|e| format!("RegisterTaskDefinition: {e}"))?;
        Ok(())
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

// ---------- ACL: SYSTEM + Administrators full control, nothing else ----------

/// Equivalent of the old
/// `acl-cli <path> /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F`
/// (inheritance flags only when `inherit` is set, i.e. for directories).
pub fn restrict_acl(path: &str, inherit: bool) -> bool {
    unsafe {
        let mut sids: Vec<PSID> = Vec::new();
        for sid_str in ["S-1-5-18", "S-1-5-32-544"] {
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

        // ACL header + 2 ACEs (header + mask + SID). 256 bytes is ample.
        let mut acl_buf = vec![0u8; 256];
        let acl = acl_buf.as_mut_ptr() as *mut ACL;
        let mut ok = InitializeAcl(acl, acl_buf.len() as u32, ACE_REVISION(2)).is_ok();
        // OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        let flags = ACE_FLAGS(if inherit { 0x01 | 0x02 } else { 0 });
        if ok {
            for sid in &sids {
                ok = AddAccessAllowedAceEx(
                    acl,
                    ACE_REVISION(2),
                    flags,
                    FILE_ALL_ACCESS.0,
                    *sid,
                )
                .is_ok();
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
