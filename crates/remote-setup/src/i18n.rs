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
}

pub fn strings(lang: Lang) -> Strings {
    match lang {
        Lang::Vi => Strings {
            title: "Thiết lập Remote",
            subtitle: "Thêm máy tính này để truy cập từ xa bằng một cú nhấp",
            language: "Ngôn ngữ",
            account_linked: "Máy tính này sẽ được thêm vào tài khoản: {user}",
            login_needed: "Đăng nhập vào tài khoản Remote",
            username: "Tên người dùng",
            password: "Mật khẩu",
            remove_mesh: "Xóa MeshCentral Agent cũ nếu tìm thấy",
            dual_input: "Thử nghiệm: hai chuột + hai bàn phím (chưa tích hợp)",
            install: "Cài đặt",
            installing: "Đang cài đặt...",
            login_step: "Đang đăng nhập",
            install_step: "Đang cài đặt RustDesk",
            config_step: "Đang cấu hình",
            enroll_step: "Đang đăng ký thiết bị",
            task_step: "Đang tạo tác vụ heartbeat",
            done: "Hoàn tất. Máy tính này đã được liên kết với {user}.",
            err_invalid: "Sai tên người dùng hoặc mật khẩu",
            err_network: "Lỗi mạng, hãy kiểm tra kết nối",
            err_server: "Lỗi máy chủ, hãy thử lại sau",
            err_limit: "Đã đạt giới hạn thiết bị",
            err_token: "Liên kết đăng ký đã hết hạn hoặc đã được sử dụng, hãy đăng nhập thay thế",
            err_generic: "Cài đặt thất bại",
            err_empty: "Vui lòng nhập tên người dùng và mật khẩu",
        },
        Lang::En => Strings {
            title: "Remote Setup",
            subtitle: "Add this computer for one-click remote access",
            language: "Language",
            account_linked: "This computer will be added to account: {user}",
            login_needed: "Sign in to your Remote account",
            username: "Username",
            password: "Password",
            remove_mesh: "Remove old MeshCentral Agent if found",
            dual_input: "Experimental: two mice + two keyboards (not integrated yet)",
            install: "Install",
            installing: "Installing...",
            login_step: "Signing in",
            install_step: "Installing RustDesk",
            config_step: "Configuring",
            enroll_step: "Enrolling device",
            task_step: "Creating heartbeat task",
            done: "Done. This computer is linked to {user}.",
            err_invalid: "Wrong username or password",
            err_network: "Network error, check your connection",
            err_server: "Server error, try again later",
            err_limit: "Device limit reached",
            err_token: "Enrollment link expired or already used, sign in instead",
            err_generic: "Installation failed",
            err_empty: "Enter username and password",
        },
        Lang::Ko => Strings {
            title: "Remote 설정",
            subtitle: "한 번의 클릭으로 원격 액세스할 수 있도록 이 컴퓨터 추가",
            language: "언어",
            account_linked: "이 컴퓨터가 다음 계정에 추가됩니다: {user}",
            login_needed: "Remote 계정에 로그인",
            username: "사용자 이름",
            password: "비밀번호",
            remove_mesh: "발견되면 이전 MeshCentral Agent 제거",
            dual_input: "실험 기능: 마우스 2개 + 키보드 2개 (아직 통합되지 않음)",
            install: "설치",
            installing: "설치 중...",
            login_step: "로그인 중",
            install_step: "RustDesk 설치 중",
            config_step: "구성 중",
            enroll_step: "장치 등록 중",
            task_step: "하트비트 작업 생성 중",
            done: "완료되었습니다. 이 컴퓨터가 {user}에 연결되었습니다.",
            err_invalid: "사용자 이름 또는 비밀번호가 잘못되었습니다",
            err_network: "네트워크 오류입니다. 연결을 확인하세요",
            err_server: "서버 오류입니다. 나중에 다시 시도하세요",
            err_limit: "장치 한도에 도달했습니다",
            err_token: "등록 링크가 만료되었거나 이미 사용되었습니다. 대신 로그인하세요",
            err_generic: "설치에 실패했습니다",
            err_empty: "사용자 이름과 비밀번호를 입력하세요",
        },
        Lang::Zh => Strings {
            title: "远程设置",
            subtitle: "添加此电脑，实现一键远程访问",
            language: "语言",
            account_linked: "此电脑将添加到帐户：{user}",
            login_needed: "登录 Remote 帐户",
            username: "用户名",
            password: "密码",
            remove_mesh: "如果找到旧版 MeshCentral Agent，则将其删除",
            dual_input: "实验功能：两个鼠标 + 两个键盘（尚未集成）",
            install: "安装",
            installing: "正在安装...",
            login_step: "正在登录",
            install_step: "正在安装 RustDesk",
            config_step: "正在配置",
            enroll_step: "正在注册设备",
            task_step: "正在创建心跳任务",
            done: "完成。此电脑已关联到 {user}。",
            err_invalid: "用户名或密码错误",
            err_network: "网络错误，请检查连接",
            err_server: "服务器错误，请稍后重试",
            err_limit: "已达到设备数量上限",
            err_token: "注册链接已过期或已使用，请改为登录",
            err_generic: "安装失败",
            err_empty: "请输入用户名和密码",
        },
    }
}
