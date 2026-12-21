#![windows_subsystem = "windows"]

mod i18n;
mod install;
mod system;

extern crate native_windows_gui as nwg;

use std::{cell::RefCell, env, fs::OpenOptions, io::Write, path::PathBuf, rc::Rc, sync::mpsc, thread};

/// Diagnostic log at %ProgramData%\Remote\setup.log. Never log the setup
/// code, password or any token — steps and error kinds only.
pub fn log(msg: &str) {
    let dir = env::var("ProgramData").map(PathBuf::from)
        .unwrap_or_else(|_| env::temp_dir()).join("Remote");
    if std::fs::create_dir_all(&dir).is_ok() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(dir.join("setup.log")) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let _ = writeln!(f, "[{secs}] {msg}");
        }
    }
}

fn fail_name(e: &install::Fail) -> String {
    match e {
        install::Fail::Invalid => "invalid-credentials".into(),
        install::Fail::Network => "network".into(),
        install::Fail::Server => "server".into(),
        install::Fail::Limit => "limit".into(),
        install::Fail::Token => "token".into(),
        install::Fail::Offline => "offline-rendezvous-unreachable".into(),
        install::Fail::Generic(m) => format!("generic: {m}"),
    }
}

enum Msg {
    Step(install::Step),
    Done(String),
    Fail(install::Fail, bool),
    CodeInfo(Result<(String, String, String), install::Fail>),
}

struct App {
    window: nwg::Window,
    title: nwg::Label,
    subtitle: nwg::Label,
    lang_label: nwg::Label,
    account: nwg::Label,
    code_label: nwg::Label,
    code_hint: nwg::Label,
    user_label: nwg::Label,
    pass_label: nwg::Label,
    status: nwg::Label,
    lang: nwg::ComboBox<String>,
    code: nwg::TextInput,
    user: nwg::TextInput,
    pass: nwg::TextInput,
    mesh: nwg::CheckBox,
    dual: nwg::CheckBox,
    install: nwg::Button,
    notice: nwg::Notice,
    state: RefCell<State>,
}

struct State {
    lang: String,
    busy: bool,
    rx: Option<mpsc::Receiver<Msg>>,
    exit_code: i32,
    filename_code: Option<String>,
    code_info: Option<(String, String)>, // (username, device_name)
    lang_touched: bool,
    payload_dir: PathBuf,
}

fn main() {
    // A panic must never be silent: record it before the process dies so
    // the NSIS error popup can point at setup.log with the real cause.
    std::panic::set_hook(Box::new(|info| {
        let payload = info.payload().downcast_ref::<&str>().map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        log(&format!("PANIC {loc} {payload}"));
    }));
    log("setup GUI starting");
    nwg::init().unwrap();
    let mut font = nwg::Font::default();
    nwg::Font::builder().family("Segoe UI").size(16).build(&mut font).unwrap();
    nwg::Font::set_global_default(Some(font));

    let args: Vec<String> = env::args().collect();
    let get = |name: &str| args.windows(2).find(|x| x[0] == name).map(|x| x[1].clone());
    let exe = get("--installer-exe").map(PathBuf::from)
        .unwrap_or_else(|| env::current_exe().unwrap());
    let payload = get("--payload").map(PathBuf::from)
        .unwrap_or_else(|| exe.parent().unwrap_or(std::path::Path::new(".")).to_path_buf());
    let lang = get("--lang").unwrap_or_else(|| "en".into());
    // One-time code lives in the downloaded filename, never inside the exe.
    let filename_code = remote_common::code_from_filename(&exe);

    let mut window = nwg::Window::default();
    nwg::Window::builder().size((460, 500)).position((300, 200))
        .title("Remote Setup").build(&mut window).unwrap();
    let label = |p: &nwg::Window, pos, size| {
        let mut x = nwg::Label::default();
        nwg::Label::builder().parent(p).position(pos).size(size).build(&mut x).unwrap();
        x
    };
    let title = label(&window, (24, 18), (410, 32));
    let subtitle = label(&window, (24, 55), (410, 28));
    let lang_label = label(&window, (24, 92), (90, 28));
    let account = label(&window, (24, 132), (410, 30));
    let code_label = label(&window, (24, 166), (100, 28));
    let code_hint = label(&window, (24, 200), (410, 28));
    let user_label = label(&window, (24, 236), (100, 28));
    let pass_label = label(&window, (24, 278), (100, 28));
    let status = label(&window, (24, 420), (410, 48));

    let mut lang_box = nwg::ComboBox::default();
    nwg::ComboBox::builder().parent(&window).position((120, 88)).size((210, 30))
        .collection(vec!["Tiếng Việt".into(), "English".into(), "한국어".into(), "中文".into()])
        .selected_index(Some(i18n::Lang::from_code(&lang).index()))
        .build(&mut lang_box).unwrap();

    let mut code = nwg::TextInput::default();
    nwg::TextInput::builder().parent(&window).position((120, 162)).size((300, 30)).build(&mut code).unwrap();
    if let Some(c) = &filename_code { code.set_text(&remote_common::group_code(c)); }
    let mut user = nwg::TextInput::default();
    nwg::TextInput::builder().parent(&window).position((120, 232)).size((300, 30)).build(&mut user).unwrap();
    let mut pass = nwg::TextInput::default();
    nwg::TextInput::builder().parent(&window).position((120, 274)).size((300, 30)).password(Some('●')).build(&mut pass).unwrap();

    let mut mesh = nwg::CheckBox::default();
    nwg::CheckBox::builder().parent(&window).position((24, 318)).size((410, 26))
        .check_state(nwg::CheckBoxState::Checked).build(&mut mesh).unwrap();
    let mut dual = nwg::CheckBox::default();
    nwg::CheckBox::builder().parent(&window).position((24, 346)).size((410, 26))
        .check_state(nwg::CheckBoxState::Unchecked).build(&mut dual).unwrap();

    let mut install_button = nwg::Button::default();
    nwg::Button::builder().parent(&window).position((300, 375)).size((120, 34)).build(&mut install_button).unwrap();
    let mut notice = nwg::Notice::default();
    nwg::Notice::builder().parent(&window).build(&mut notice).unwrap();

    let app = Rc::new(App {
        window, title, subtitle, lang_label, account, code_label, code_hint, user_label, pass_label, status,
        lang: lang_box, code, user, pass, mesh, dual, install: install_button, notice,
        state: RefCell::new(State { lang, busy: false, rx: None, exit_code: 1, filename_code, code_info: None, lang_touched: false, payload_dir: payload }),
    });

    app.status.set_text("");
    apply_lang(&app);
    // Code field always visible (prefilled from filename); login is fallback.
    if app.state.borrow().filename_code.is_some() {
        check_code_async(&app);
    }

    let a = app.clone();
    let wh = a.window.handle.clone();
    nwg::bind_event_handler(&wh, &wh, move |evt, _, handle| {
        if handle == a.window.handle {
            if evt == nwg::Event::OnWindowClose {
                // Closing after a successful install must keep exit 0.
                let mut st = a.state.borrow_mut();
                if st.exit_code != 0 { st.exit_code = 2; }
                log(&format!("window closed, exit_code={}", st.exit_code));
                drop(st);
                nwg::stop_thread_dispatch();
            }
        } else if handle == a.install.handle && evt == nwg::Event::OnButtonClick {
            start(&a);
        } else if handle == a.lang.handle && evt == nwg::Event::OnComboxBoxSelection {
            let i = a.lang.selection().unwrap_or(1);
            let mut st = a.state.borrow_mut();
            st.lang = i18n::Lang::from_index(i).code().into();
            st.lang_touched = true;
            drop(st);
            apply_lang(&a);
        } else if handle == a.notice.handle && evt == nwg::Event::OnNotice {
            drain(&a);
        }
    });
    nwg::dispatch_thread_events();
    std::process::exit(app.state.borrow().exit_code);
}

fn apply_lang(a: &Rc<App>) {
    let lang = i18n::Lang::from_code(&a.state.borrow().lang);
    let s = i18n::strings(lang);
    a.window.set_text(s.title);
    a.title.set_text(s.title);
    a.subtitle.set_text(s.subtitle);
    a.lang_label.set_text(s.language);
    a.code_label.set_text(s.code_label);
    a.code_hint.set_text(s.code_hint);
    a.user_label.set_text(s.username);
    a.pass_label.set_text(s.password);
    a.mesh.set_text(s.remove_mesh);
    a.dual.set_text(s.dual_input);
    a.install.set_text(s.install);
    let info = a.state.borrow().code_info.clone();
    match info {
        Some((user, device)) => a.account.set_text(
            &s.account_linked.replace("{user}", &user).replace("{device}", &device)),
        None => a.account.set_text(s.login_needed),
    }
}

fn check_code_async(a: &Rc<App>) {
    let code = a.code.text();
    let Some(normalized) = remote_common::normalize_code(&code) else { return };
    let (tx, rx) = mpsc::channel();
    a.state.borrow_mut().rx = Some(rx);
    a.status.set_text(i18n::strings(i18n::Lang::from_code(&a.state.borrow().lang)).checking_code);
    let notice = a.notice.sender();
    log("code-info: checking filename code");
    thread::spawn(move || {
        let r = install::code_info(&normalized)
            .map(|i| (i.username, i.device_name, i.language));
        match &r {
            Ok((user, device, _)) => log(&format!("code-info ok: account={user} device={device}")),
            Err(e) => log(&format!("code-info failed: {}", fail_name(e))),
        }
        let _ = tx.send(Msg::CodeInfo(r));
        notice.notice();
    });
}

fn start(a: &Rc<App>) {
    let mut st = a.state.borrow_mut();
    if st.busy { return; }
    let code_raw = a.code.text();
    let code = remote_common::normalize_code(&code_raw);
    let user = a.user.text();
    let pass = a.pass.text();
    if code.is_none() && !code_raw.trim().is_empty() {
        a.status.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).err_token);
        return;
    }
    if code.is_none() && (user.trim().is_empty() || pass.is_empty()) {
        a.status.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).err_empty);
        return;
    }
    st.busy = true;
    let (tx, rx) = mpsc::channel();
    st.rx = Some(rx);
    a.install.set_enabled(false);
    a.code.set_enabled(false);
    a.user.set_enabled(false);
    a.pass.set_enabled(false);
    a.status.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).installing);
    let payload = st.payload_dir.clone();
    let mesh = a.mesh.check_state() == nwg::CheckBoxState::Checked;
    let dual = a.dual.check_state() == nwg::CheckBoxState::Checked;
    let notice = a.notice.sender();
    let lang = i18n::Lang::from_code(&st.lang);
    drop(st);
    thread::spawn(move || {
        let result = if let Some(code) = code {
            // Validate first: a dead code must not install anything.
            match install::code_info(&code) {
                Ok(info) => {
                    let opts = install::Opts { payload_dir: payload, lang: i18n::Lang::from_code(&info.language), remove_mesh: mesh, dual_input: dual };
                    install::run(&code, &info.device_name, &info.username, &opts,
                        &|s| { let _ = tx.send(Msg::Step(s)); notice.notice(); })
                        .map(|_| info.username)
                        .map_err(|e| (e, true))
                }
                Err(e) => Err((e, true)),
            }
        } else {
            let login = install::login(&user, &pass).map_err(|e| (e, false));
            match login {
                Ok((token, name)) => install::run(&token, "", &name, &install::Opts { payload_dir: payload, lang, remove_mesh: mesh, dual_input: dual },
                    &|s| { let _ = tx.send(Msg::Step(s)); notice.notice(); })
                    .map(|_| name).map_err(|e| (e, false)),
                Err(e) => Err(e),
            }
        };
        let m = match result { Ok(u) => Msg::Done(u), Err((e, t)) => Msg::Fail(e, t) };
        let _ = tx.send(m);
        notice.notice();
    });
}

fn drain(a: &Rc<App>) {
    // Collect first, process after: holding `state.borrow()` across the
    // loop while CodeInfo(Ok) calls `borrow_mut()` panicked with
    // "already borrowed" and panic=abort killed the GUI ~0.5s after it
    // opened (v1.2.1 Korea-machine crash). Never borrow across handling.
    let msgs: Vec<Msg> = {
        let st = a.state.borrow();
        match st.rx.as_ref() {
            Some(rx) => rx.try_iter().collect(),
            None => Vec::new(),
        }
    };
    let mut done = None;
    for m in msgs {
        match m {
            Msg::Step(s) => { let st = i18n::strings(i18n::Lang::from_code(&a.state.borrow().lang)); a.status.set_text(match s { install::Step::Login => st.login_step, install::Step::Install => st.install_step, install::Step::InstallSilent => st.silent_step, install::Step::InstallService => st.service_step, install::Step::ServiceStart => st.service_start_step, install::Step::Config => st.config_step, install::Step::Verify => st.verify_step, install::Step::Enroll => st.enroll_step, install::Step::Task => st.task_step }); }
            Msg::Done(u) => done = Some(Ok(u)),
            Msg::Fail(e, token) => done = Some(Err((e, token))),
            Msg::CodeInfo(Ok((user, device, language))) => {
                let touched = a.state.borrow().lang_touched;
                a.state.borrow_mut().code_info = Some((user, device));
                if !touched {
                    let l = i18n::Lang::from_code(&language);
                    a.state.borrow_mut().lang = l.code().into();
                    a.lang.set_selection(Some(l.index()));
                }
                a.status.set_text("");
                apply_lang(a);
                log("code-info applied to GUI");
            }
            Msg::CodeInfo(Err(_)) => {
                a.status.set_text(i18n::strings(i18n::Lang::from_code(&a.state.borrow().lang)).err_token);
            }
        }
    }
    if let Some(r) = done {
        let mut st = a.state.borrow_mut();
        st.busy = false;
        a.install.set_enabled(true);
        a.code.set_enabled(true);
        a.user.set_enabled(true);
        a.pass.set_enabled(true);
        match r {
            Ok(u) => {
                let s = i18n::strings(i18n::Lang::from_code(&st.lang));
                a.status.set_text(&s.done.replace("{user}", &u));
                st.exit_code = 0;
                a.install.set_enabled(false);
                log("install done, closing GUI with exit 0");
                drop(st);
                // NSIS finish page follows; do not strand the user here.
                nwg::stop_thread_dispatch();
            }
            Err((e, true)) if matches!(e, install::Fail::Token) => {
                log(&format!("install failed: {}", fail_name(&e)));
                report_failure_async(a, &e);
                st.code_info = None;
                a.account.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).login_needed);
                a.status.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).err_token);
            }
            Err((e, _)) => {
                log(&format!("install failed: {}", fail_name(&e)));
                report_failure_async(a, &e);
                let s = i18n::strings(i18n::Lang::from_code(&st.lang));
                let note = s.log_sent_note;
                a.status.set_text(&format!("{}{note}", match e { install::Fail::Invalid => s.err_invalid, install::Fail::Network => s.err_network, install::Fail::Server => s.err_server, install::Fail::Limit => s.err_limit, install::Fail::Token => s.err_token, install::Fail::Offline => s.err_offline, install::Fail::Generic(_) => s.err_generic }));
            }
        }
    }
}

/// Send setup.log to the backend after a failure (best-effort, own
/// thread, never blocks or masks the original error).
fn report_failure_async(a: &Rc<App>, e: &install::Fail) {
    let code = remote_common::normalize_code(&a.code.text());
    let kind = fail_name(e);
    thread::spawn(move || install::report_failure(code.as_deref(), &kind));
}
