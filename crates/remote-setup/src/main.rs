#![windows_subsystem = "windows"]

mod i18n;
mod install;
mod system;

extern crate native_windows_gui as nwg;

use std::{cell::RefCell, env, path::PathBuf, rc::Rc, sync::mpsc, thread, time::{SystemTime, UNIX_EPOCH}};

enum Msg {
    Step(install::Step),
    Done(String),
    Fail(install::Fail, bool),
}

struct App {
    window: nwg::Window,
    title: nwg::Label,
    subtitle: nwg::Label,
    lang_label: nwg::Label,
    account: nwg::Label,
    user_label: nwg::Label,
    pass_label: nwg::Label,
    status: nwg::Label,
    lang: nwg::ComboBox<String>,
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
    trailer: Option<remote_common::Trailer>,
    payload_dir: PathBuf,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

fn main() {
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
    let trailer = remote_common::read_trailer(&exe).filter(|t| t.expires_at == 0 || t.expires_at > now());

    let mut window = nwg::Window::default();
    nwg::Window::builder().size((460, 430)).position((300, 200))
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
    let user_label = label(&window, (24, 174), (100, 28));
    let pass_label = label(&window, (24, 216), (100, 28));
    let status = label(&window, (24, 350), (410, 48));

    let mut lang_box = nwg::ComboBox::default();
    nwg::ComboBox::builder().parent(&window).position((120, 88)).size((210, 30))
        .collection(vec!["Tiếng Việt".into(), "English".into(), "한국어".into(), "中文".into()])
        .selected_index(Some(i18n::Lang::from_code(&lang).index()))
        .build(&mut lang_box).unwrap();

    let mut user = nwg::TextInput::default();
    nwg::TextInput::builder().parent(&window).position((120, 170)).size((300, 30)).build(&mut user).unwrap();
    let mut pass = nwg::TextInput::default();
    nwg::TextInput::builder().parent(&window).position((120, 212)).size((300, 30)).password(Some('●')).build(&mut pass).unwrap();

    let mut mesh = nwg::CheckBox::default();
    nwg::CheckBox::builder().parent(&window).position((24, 256)).size((410, 26))
        .check_state(nwg::CheckBoxState::Checked).build(&mut mesh).unwrap();
    let mut dual = nwg::CheckBox::default();
    nwg::CheckBox::builder().parent(&window).position((24, 284)).size((410, 26))
        .check_state(nwg::CheckBoxState::Unchecked).build(&mut dual).unwrap();

    let mut install_button = nwg::Button::default();
    nwg::Button::builder().parent(&window).position((300, 305)).size((120, 34)).build(&mut install_button).unwrap();
    let mut notice = nwg::Notice::default();
    nwg::Notice::builder().parent(&window).build(&mut notice).unwrap();

    let app = Rc::new(App {
        window, title, subtitle, lang_label, account, user_label, pass_label, status,
        lang: lang_box, user, pass, mesh, dual, install: install_button, notice,
        state: RefCell::new(State { lang, busy: false, rx: None, exit_code: 1, trailer, payload_dir: payload }),
    });

    app.status.set_text("");
    apply_lang(&app);
    let token_mode = app.state.borrow().trailer.is_some();
    app.account.set_visible(true);
    app.user_label.set_visible(!token_mode);
    app.pass_label.set_visible(!token_mode);
    app.user.set_visible(!token_mode);
    app.pass.set_visible(!token_mode);

    let a = app.clone();
    let wh = a.window.handle.clone();
    nwg::bind_event_handler(&wh, &wh, move |evt, _, handle| {
        if handle == a.window.handle {
            if evt == nwg::Event::OnWindowClose {
                a.state.borrow_mut().exit_code = 2;
                nwg::stop_thread_dispatch();
            }
        } else if handle == a.install.handle && evt == nwg::Event::OnButtonClick {
            start(&a);
        } else if handle == a.lang.handle && evt == nwg::Event::OnComboxBoxSelection {
            let i = a.lang.selection().unwrap_or(1);
            a.state.borrow_mut().lang = i18n::Lang::from_index(i).code().into();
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
    a.user_label.set_text(s.username);
    a.pass_label.set_text(s.password);
    a.mesh.set_text(s.remove_mesh);
    a.dual.set_text(s.dual_input);
    a.install.set_text(s.install);
    let trailer = a.state.borrow().trailer.clone();
    match trailer {
        Some(t) => a.account.set_text(&s.account_linked.replace("{user}", &t.username)),
        None => a.account.set_text(s.login_needed),
    }
}

fn start(a: &Rc<App>) {
    let mut st = a.state.borrow_mut();
    if st.busy { return; }
    let token_mode = st.trailer.is_some();
    let user = a.user.text();
    let pass = a.pass.text();
    if !token_mode && (user.trim().is_empty() || pass.is_empty()) {
        a.status.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).err_empty);
        return;
    }
    st.busy = true;
    let (tx, rx) = mpsc::channel();
    st.rx = Some(rx);
    a.install.set_enabled(false);
    a.user.set_enabled(false);
    a.pass.set_enabled(false);
    a.status.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).installing);
    let trailer = st.trailer.clone();
    let payload = st.payload_dir.clone();
    let mesh = a.mesh.check_state() == nwg::CheckBoxState::Checked;
    let dual = a.dual.check_state() == nwg::CheckBoxState::Checked;
    let notice = a.notice.sender();
    let lang = i18n::Lang::from_code(&st.lang);
    drop(st);
    thread::spawn(move || {
        let result = if let Some(t) = trailer {
            install::run(&t.token, &t.username, &install::Opts { payload_dir: payload, lang, remove_mesh: mesh, dual_input: dual },
                &|s| { let _ = tx.send(Msg::Step(s)); notice.notice(); })
                .map(|_| t.username)
                .map_err(|e| (e, true))
        } else {
            let login = install::login(&user, &pass).map_err(|e| (e, false));
            match login {
                Ok((token, name)) => install::run(&token, &name, &install::Opts { payload_dir: payload, lang, remove_mesh: mesh, dual_input: dual },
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
    let mut done = None;
    if let Some(rx) = a.state.borrow().rx.as_ref() {
        while let Ok(m) = rx.try_recv() {
            match m {
                Msg::Step(s) => { let st = i18n::strings(i18n::Lang::from_code(&a.state.borrow().lang)); a.status.set_text(match s { install::Step::Login => st.login_step, install::Step::Install => st.install_step, install::Step::Config => st.config_step, install::Step::Enroll => st.enroll_step, install::Step::Task => st.task_step }); }
                Msg::Done(u) => done = Some(Ok(u)),
                Msg::Fail(e, token) => done = Some(Err((e, token))),
            }
        }
    }
    if let Some(r) = done {
        let mut st = a.state.borrow_mut();
        st.busy = false;
        a.install.set_enabled(true);
        a.user.set_enabled(true);
        a.pass.set_enabled(true);
        match r {
            Ok(u) => { let s = i18n::strings(i18n::Lang::from_code(&st.lang)); a.status.set_text(&s.done.replace("{user}", &u)); st.exit_code = 0; a.install.set_enabled(false); }
            Err((e, true)) if matches!(e, install::Fail::Token) => {
                st.trailer = None;
                a.account.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).login_needed);
                a.status.set_text(i18n::strings(i18n::Lang::from_code(&st.lang)).err_token);
                a.account.set_visible(true);
                a.user_label.set_visible(true); a.pass_label.set_visible(true);
                a.user.set_visible(true); a.pass.set_visible(true);
            }
            Err((e, _)) => { let s = i18n::strings(i18n::Lang::from_code(&st.lang)); a.status.set_text(match e { install::Fail::Invalid => s.err_invalid, install::Fail::Network => s.err_network, install::Fail::Server => s.err_server, install::Fail::Limit => s.err_limit, install::Fail::Token => s.err_token, install::Fail::Generic(_) => s.err_generic }); }
        }
    }
}
