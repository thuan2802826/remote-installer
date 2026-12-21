#[derive(Clone, Copy, PartialEq)]
pub enum Lang {
    Vi,
    En,
    Ko,
    Zh,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Self::Vi => "vn",
            Self::En => "en",
            Self::Ko => "ko",
            Self::Zh => "zh-cn",
        }
    }

    pub fn from_code(s: &str) -> Lang {
        let s = s.to_ascii_lowercase();
        if s == "vi" || s == "vn" {
            Self::Vi
        } else if s == "ko" {
            Self::Ko
        } else if s.starts_with("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Vi => 0,
            Self::En => 1,
            Self::Ko => 2,
            Self::Zh => 3,
        }
    }

    pub fn from_index(i: usize) -> Lang {
        match i {
            0 => Self::Vi,
            2 => Self::Ko,
            3 => Self::Zh,
            _ => Self::En,
        }
    }
}

pub struct Strings {
    pub title: &'static str,
    pub subtitle: &'static str,
    pub language: &'static str,
    pub account_linked: &'static str,
    pub login_needed: &'static str,
    pub username: &'static str,
    pub password: &'static str,
    pub remove_mesh: &'static str,
    pub dual_input: &'static str,
    pub install: &'static str,
    pub installing: &'static str,
    pub login_step: &'static str,
    pub install_step: &'static str,
    pub silent_step: &'static str,
    pub service_step: &'static str,
    pub service_start_step: &'static str,
    pub verify_step: &'static str,
    pub err_offline: &'static str,
    pub config_step: &'static str,
    pub enroll_step: &'static str,
    pub task_step: &'static str,
    pub done: &'static str,
    pub err_invalid: &'static str,
    pub err_network: &'static str,
    pub err_server: &'static str,
    pub err_limit: &'static str,
    pub err_token: &'static str,
    pub err_generic: &'static str,
    pub err_empty: &'static str,
    pub code_label: &'static str,
    pub code_hint: &'static str,
    pub checking_code: &'static str,
}

pub fn strings(lang: Lang) -> Strings {
    match lang {
        Lang::Vi => Strings {
            title: "Thiết lập Remote",
            subtitle: "Chỉ cài nếu anh tin tài khoản bên dưới. Tài khoản đó sẽ xem và điều khiển máy này.",
            language: "Ngôn ngữ",
            account_linked: "Máy \"{device}\" sẽ được thêm vào tài khoản: {user}",
            login_needed: "Đăng nhập vào tài khoản Remote",
            username: "Tên người dùng",
            password: "Mật khẩu",
            remove_mesh: "Xóa MeshCentral Agent cũ nếu tìm thấy",
            dual_input: "Hai chuột + hai bàn phím: cài agent chạy khi đăng nhập",
            install: "Cho phép & cài",
            installing: "Đang cài đặt...",
            login_step: "Đang đăng nhập",
            install_step: "Đang cài đặt RustDesk",
            silent_step: "Đang cài đặt RustDesk (bước 1/3: chương trình)",
            service_step: "Đang cài đặt RustDesk (bước 2/3: dịch vụ)",
            service_start_step: "Đang cài đặt RustDesk (bước 3/3: khởi động dịch vụ)",
            verify_step: "Đang kiểm tra kết nối tới máy chủ",
            err_offline: "Đã cài nhưng không kết nối được tới máy chủ Remote (cổng 21116). Kiểm tra mạng/tường lửa rồi cài lại. Nhật ký: C:\\ProgramData\\Remote\\setup.log",
            config_step: "Đang cấu hình",
            enroll_step: "Đang đăng ký thiết bị",
            task_step: "Đang cài agent nền",
            done: "Hoàn tất. Máy tính này đã được liên kết với {user}.",
            err_invalid: "Sai tên người dùng hoặc mật khẩu",
            err_network: "Lỗi mạng, hãy kiểm tra kết nối",
            err_server: "Lỗi máy chủ, hãy thử lại sau",
            err_limit: "Đã đạt giới hạn thiết bị",
            err_token: "Mã đã hết hạn, đã dùng hoặc bị hủy. Nhập mã mới từ web hoặc đăng nhập thay thế.",
            err_generic: "Cài đặt thất bại",
            err_empty: "Vui lòng nhập tên người dùng và mật khẩu",
            code_label: "Mã cài đặt",
            code_hint: "Mã nằm trong tên file. Nếu file bị đổi tên, nhập mã hiện trên web.",
            checking_code: "Đang kiểm tra mã...",
        },
        Lang::En => Strings {
            title: "Remote Setup",
            subtitle: "Only install if you trust the account below. It will see and control this computer.",
            language: "Language",
            account_linked: "Computer \"{device}\" will be added to account: {user}",
            login_needed: "Sign in to your Remote account",
            username: "Username",
            password: "Password",
            remove_mesh: "Remove old MeshCentral Agent if found",
            dual_input: "Two mice + two keyboards: install the logon input agent",
            install: "Allow & install",
            installing: "Installing...",
            login_step: "Signing in",
            install_step: "Installing RustDesk",
            silent_step: "Installing RustDesk (step 1/3: program)",
            service_step: "Installing RustDesk (step 2/3: service)",
            service_start_step: "Installing RustDesk (step 3/3: starting service)",
            verify_step: "Checking connection to the server",
            err_offline: "Installed, but cannot reach the Remote server (port 21116). Check network/firewall and install again. Log: C:\\ProgramData\\Remote\\setup.log",
            config_step: "Configuring",
            enroll_step: "Enrolling device",
            task_step: "Installing background agent",
            done: "Done. This computer is linked to {user}.",
            err_invalid: "Wrong username or password",
            err_network: "Network error, check your connection",
            err_server: "Server error, try again later",
            err_limit: "Device limit reached",
            err_token: "Code expired, used or cancelled. Enter a new code from the web or sign in instead.",
            err_generic: "Installation failed",
            err_empty: "Enter username and password",
            code_label: "Setup code",
            code_hint: "The code is in the filename. If renamed, type the code shown on the web.",
            checking_code: "Checking code...",
        },
        Lang::Ko => Strings {
            title: "Remote 설정",
            subtitle: "아래 계정을 신뢰할 때만 설치하세요. 해당 계정이 이 컴퓨터를 보고 제어합니다.",
            language: "언어",
            account_linked: "컴퓨터 \"{device}\"가 다음 계정에 추가됩니다: {user}",
            login_needed: "Remote 계정에 로그인",
            username: "사용자 이름",
            password: "비밀번호",
            remove_mesh: "발견되면 이전 MeshCentral Agent 제거",
            dual_input: "마우스 2개 + 키보드 2개: 로그인 시 실행되는 입력 에이전트 설치",
            install: "설치",
            installing: "설치 중...",
            login_step: "로그인 중",
            install_step: "RustDesk 설치 중",
            silent_step: "RustDesk 설치 중 (1/3단계: 프로그램)",
            service_step: "RustDesk 설치 중 (2/3단계: 서비스)",
            service_start_step: "RustDesk 설치 중 (3/3단계: 서비스 시작)",
            verify_step: "서버 연결 확인 중",
            err_offline: "설치되었지만 Remote 서버(21116 포트)에 연결할 수 없습니다. 네트워크/방화벽을 확인하고 다시 설치하세요. 로그: C:\\ProgramData\\Remote\\setup.log",
            config_step: "구성 중",
            enroll_step: "장치 등록 중",
            task_step: "백그라운드 에이전트 설치 중",
            done: "완료되었습니다. 이 컴퓨터가 {user}에 연결되었습니다.",
            err_invalid: "사용자 이름 또는 비밀번호가 잘못되었습니다",
            err_network: "네트워크 오류입니다. 연결을 확인하세요",
            err_server: "서버 오류입니다. 나중에 다시 시도하세요",
            err_limit: "장치 한도에 도달했습니다",
            err_token: "등록 링크가 만료되었거나 이미 사용되었습니다. 대신 로그인하세요",
            err_generic: "설치에 실패했습니다",
            err_empty: "사용자 이름과 비밀번호를 입력하세요",
            code_label: "설치 코드",
            code_hint: "코드는 파일 이름에 있습니다. 이름이 바뀌었으면 웹에 표시된 코드를 입력하세요.",
            checking_code: "코드 확인 중...",
        },
        Lang::Zh => Strings {
            title: "远程设置",
            subtitle: "仅在信任下方账号时安装。该账号将查看并控制此电脑。",
            language: "语言",
            account_linked: "电脑“{device}”将添加到帐户：{user}",
            login_needed: "登录 Remote 帐户",
            username: "用户名",
            password: "密码",
            remove_mesh: "如果找到旧版 MeshCentral Agent，则将其删除",
            dual_input: "两个鼠标 + 两个键盘：安装登录时运行的输入代理",
            install: "安装",
            installing: "正在安装...",
            login_step: "正在登录",
            install_step: "正在安装 RustDesk",
            silent_step: "正在安装 RustDesk（第 1/3 步：程序）",
            service_step: "正在安装 RustDesk（第 2/3 步：服务）",
            service_start_step: "正在安装 RustDesk（第 3/3 步：启动服务）",
            verify_step: "正在检查与服务器的连接",
            err_offline: "已安装，但无法连接 Remote 服务器（21116 端口）。请检查网络/防火墙后重新安装。日志：C:\\ProgramData\\Remote\\setup.log",
            config_step: "正在配置",
            enroll_step: "正在注册设备",
            task_step: "正在安装后台代理",
            done: "完成。此电脑已关联到 {user}。",
            err_invalid: "用户名或密码错误",
            err_network: "网络错误，请检查连接",
            err_server: "服务器错误，请稍后重试",
            err_limit: "已达到设备数量上限",
            err_token: "注册链接已过期或已使用，请改为登录",
            err_generic: "安装失败",
            err_empty: "请输入用户名和密码",
            code_label: "安装代码",
            code_hint: "代码在文件名中。如果文件已改名，请输入网页上显示的代码。",
            checking_code: "正在检查代码...",
        },
    }
}
