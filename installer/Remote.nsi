Unicode true

!include "MUI2.nsh"
!include "LogicLib.nsh"

Name "Remote"
OutFile "..\Remote-Setup.exe"
InstallDir "$PROGRAMFILES64\Remote"
RequestExecutionLevel admin
; Non-solid LZMA: a solid-compressed 27MB overlay on an unsigned SFX
; reads as packed to ML antivirus models. Per-file compression costs a
; little size and keeps each payload file individually recognisable.
SetCompressor lzma
SetDatablockOptimize on

VIProductVersion "1.3.3.0"
VIAddVersionKey "ProductName" "Remote (remote.serverlab.cv)"
VIAddVersionKey "CompanyName" "ServerLab - remote.serverlab.cv"
VIAddVersionKey "FileDescription" "Remote Setup - enroll this computer at remote.serverlab.cv"
VIAddVersionKey "InternalName" "Remote-Setup"
VIAddVersionKey "OriginalFilename" "Remote-Setup.exe"
VIAddVersionKey "ProductVersion" "1.3.3.0"
VIAddVersionKey "FileVersion" "1.3.3.0"
VIAddVersionKey "LegalCopyright" "ServerLab (remote.serverlab.cv); includes unmodified RustDesk (AGPL-3.0)"
VIAddVersionKey "Comments" "One-click remote access enrollment for remote.serverlab.cv. The one-time setup code is in the downloaded filename, not inside this file."

!define MUI_WELCOMEFINISHPAGE_BITMAP "assets\welcome.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "assets\welcome.bmp"
!define MUI_ICON "assets\remote.ico"
!define MUI_UNICON "assets\remote.ico"
!define MUI_ABORTWARNING

Var LangCode
Var PayloadDir

!define MUI_WELCOMEPAGE_TITLE "$(welcome_title)"
!define MUI_WELCOMEPAGE_TEXT "$(welcome_text)"
!define MUI_LICENSEPAGE_TEXT_HEADER "$(license_header)"
!define MUI_INSTFILESPAGE_TITLE "$(instfiles_header)"
!define MUI_INSTFILESPAGE_TEXT "$(instfiles_sub)"
!define MUI_FINISHPAGE_TITLE "$(finish_title)"
!define MUI_FINISHPAGE_TEXT "$(finish_text)"

!define MUI_UNCONFIRMPAGE_TEXT "$(uninstall_confirm)"
!define MUI_UNINSTFILESPAGE_TITLE "$(instfiles_header)"
!define MUI_UNINSTFILESPAGE_TEXT "$(instfiles_sub)"
!define MUI_UNFINISHPAGE_TITLE "$(finish_title)"
!define MUI_UNFINISHPAGE_TEXT "$(uninstall_done)"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "LICENSE.txt"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "VIETNAMESE"
!insertmacro MUI_LANGUAGE "ENGLISH"
!insertmacro MUI_LANGUAGE "KOREAN"
!insertmacro MUI_LANGUAGE "SIMPCHINESE"

; LangString must come AFTER MUI_LANGUAGE or every custom string
; renders empty (blank Welcome page, empty error popup in v1.2.1).
LangString welcome_title ${LANG_VIETNAMESE} "Remote"
LangString welcome_title ${LANG_ENGLISH} "Remote"
LangString welcome_title ${LANG_KOREAN} "Remote"
LangString welcome_title ${LANG_SIMPCHINESE} "Remote"

LangString welcome_text ${LANG_VIETNAMESE} "Trình cài đặt Remote sẽ đăng ký quyền truy cập từ xa một lần trên máy tính này."
LangString welcome_text ${LANG_ENGLISH} "The Remote installer will enroll this computer for one-click remote access."
LangString welcome_text ${LANG_KOREAN} "Remote 설치 프로그램이 이 컴퓨터를 원클릭 원격 액세스에 등록합니다."
LangString welcome_text ${LANG_SIMPCHINESE} "Remote 安装程序将为此计算机注册一键远程访问。"

LangString license_header ${LANG_VIETNAMESE} "Thỏa thuận cấp phép"
LangString license_header ${LANG_ENGLISH} "License Agreement"
LangString license_header ${LANG_KOREAN} "사용권 계약"
LangString license_header ${LANG_SIMPCHINESE} "许可协议"

LangString instfiles_header ${LANG_VIETNAMESE} "Đang cài đặt Remote"
LangString instfiles_header ${LANG_ENGLISH} "Installing Remote"
LangString instfiles_header ${LANG_KOREAN} "Remote 설치 중"
LangString instfiles_header ${LANG_SIMPCHINESE} "正在安装 Remote"

LangString instfiles_sub ${LANG_VIETNAMESE} "Vui lòng đợi trong khi Remote được cài đặt."
LangString instfiles_sub ${LANG_ENGLISH} "Please wait while Remote is installed."
LangString instfiles_sub ${LANG_KOREAN} "Remote가 설치되는 동안 기다려 주세요."
LangString instfiles_sub ${LANG_SIMPCHINESE} "请等待 Remote 安装完成。"

LangString finish_title ${LANG_VIETNAMESE} "Hoàn tất cài đặt Remote"
LangString finish_title ${LANG_ENGLISH} "Remote Installation Complete"
LangString finish_title ${LANG_KOREAN} "Remote 설치 완료"
LangString finish_title ${LANG_SIMPCHINESE} "Remote 安装完成"

LangString finish_text ${LANG_VIETNAMESE} "Remote đã được cài đặt và đăng ký quyền truy cập từ xa."
LangString finish_text ${LANG_ENGLISH} "Remote has been installed and remote access enrollment is complete."
LangString finish_text ${LANG_KOREAN} "Remote가 설치되었으며 원격 액세스 등록이 완료되었습니다."
LangString finish_text ${LANG_SIMPCHINESE} "Remote 已安装完成，远程访问注册已完成。"

LangString gui_failed ${LANG_VIETNAMESE} "Không thể hoàn tất đăng ký Remote. Mã lỗi: $0.$\nNhật ký: C:\ProgramData\Remote\setup.log"
LangString gui_failed ${LANG_ENGLISH} "Remote enrollment failed. Error code: $0.$\nLog: C:\ProgramData\Remote\setup.log"
LangString gui_failed ${LANG_KOREAN} "Remote 등록에 실패했습니다. 오류 코드: $0.$\n로그: C:\ProgramData\Remote\setup.log"
LangString gui_failed ${LANG_SIMPCHINESE} "Remote 注册失败。错误代码：$0。$\n日志：C:\ProgramData\Remote\setup.log"

LangString uninstall_confirm ${LANG_VIETNAMESE} "Bạn có chắc muốn gỡ cài đặt Remote không?"
LangString uninstall_confirm ${LANG_ENGLISH} "Are you sure you want to uninstall Remote?"
LangString uninstall_confirm ${LANG_KOREAN} "Remote를 제거하시겠습니까?"
LangString uninstall_confirm ${LANG_SIMPCHINESE} "确定要卸载 Remote 吗？"

LangString uninstall_done ${LANG_VIETNAMESE} "Remote đã được gỡ cài đặt."
LangString uninstall_done ${LANG_ENGLISH} "Remote has been uninstalled."
LangString uninstall_done ${LANG_KOREAN} "Remote가 제거되었습니다."
LangString uninstall_done ${LANG_SIMPCHINESE} "Remote 已卸载。"

LangString installing ${LANG_VIETNAMESE} "Đang đăng ký Remote..."
LangString installing ${LANG_ENGLISH} "Enrolling Remote..."
LangString installing ${LANG_KOREAN} "Remote 등록 중..."
LangString installing ${LANG_SIMPCHINESE} "正在注册 Remote..."


Function .onInit
    SetShellVarContext all

    !insertmacro MUI_LANGDLL_DISPLAY

    StrCmp $LANGUAGE 1066 0 +2
        StrCpy $LangCode "vn"
    StrCmp $LANGUAGE 1033 0 +2
        StrCpy $LangCode "en"
    StrCmp $LANGUAGE 1042 0 +2
        StrCpy $LangCode "ko"
    StrCmp $LANGUAGE 2052 0 +2
        StrCpy $LangCode "zh-cn"

    StrCmp $LangCode "" 0 +2
        StrCpy $LangCode "en"
FunctionEnd

Function un.onInit
    SetShellVarContext all
FunctionEnd

Section "Install"
    SetShellVarContext all

    ; Payload goes to a per-session subdirectory of the install
    ; directory (Program Files), never extracted to %TEMP% and executed
    ; from there: temp-exec of a dropped binary is a classic dropper
    ; pattern ML models flag. The unique subdir matters: a leftover
    ; setup GUI from a previous attempt keeps $INSTDIR\remote-setup.exe
    ; locked, and overwriting it made NSIS pop the English
    ; Abort/Retry/Ignore "Error opening file for writing" dialog
    ; (Korea machine, v1.3.2). A fresh directory cannot collide with
    ; any locked file, so no such dialog can appear.
    System::Call 'kernel32::GetCurrentProcessId() i .r0'
    StrCpy $PayloadDir "$INSTDIR\setup-$0"
    ${If} ${FileExists} "$PayloadDir\remote-setup.exe"
        StrCpy $PayloadDir "$INSTDIR\setup-$0-$HWNDPARENT"
    ${EndIf}
    CreateDirectory "$INSTDIR"
    CreateDirectory "$PayloadDir"
    SetOutPath "$PayloadDir"
    File "payload\rustdesk.exe"
    File "payload\remote-setup.exe"
    File "payload\remote-agent.exe"
    File "payload\remote-input-agent.exe"

    DetailPrint "$(installing)"

    ExecWait '"$PayloadDir\remote-setup.exe" --payload "$PayloadDir" --installer-exe "$EXEPATH" --lang $LangCode' $0

    ${If} $0 != 0
        ; Enrollment did not complete: remove only this session's
        ; payload. An existing install/binding in $INSTDIR is left
        ; untouched so a failed upgrade never breaks the old agent.
        Delete "$PayloadDir\rustdesk.exe"
        Delete "$PayloadDir\remote-setup.exe"
        Delete "$PayloadDir\remote-agent.exe"
        Delete "$PayloadDir\remote-input-agent.exe"
        SetOutPath "$INSTDIR"
        RMDir /r "$PayloadDir"
        MessageBox MB_ICONSTOP|MB_OK "$(gui_failed)" /SD IDOK
        Abort
    ${EndIf}

    ; Keep the agent copy in $INSTDIR (uninstaller + DisplayIcon).
    ; Rename any locked previous copy aside first (renaming a running
    ; exe is allowed) so CopyFiles never hits a locked destination.
    ${If} ${FileExists} "$INSTDIR\remote-agent.exe"
        Rename "$INSTDIR\remote-agent.exe" "$INSTDIR\remote-agent.exe.old-$0"
    ${EndIf}
    CopyFiles /SILENT "$PayloadDir\remote-agent.exe" "$INSTDIR\remote-agent.exe"
    Delete "$INSTDIR\remote-agent.exe.old-$0"

    ; Setup GUI, bundled RustDesk and input-agent payload copies are
    ; install-time only (RustDesk installs under Program Files\RustDesk,
    ; input agent runs from ProgramData).
    Delete "$PayloadDir\remote-setup.exe"
    Delete "$PayloadDir\rustdesk.exe"
    Delete "$PayloadDir\remote-agent.exe"
    Delete "$PayloadDir\remote-input-agent.exe"
    SetOutPath "$INSTDIR"
    RMDir /r "$PayloadDir"

    WriteUninstaller "$INSTDIR\Uninstall.exe"

    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "DisplayName" "Remote"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "DisplayVersion" "1.3.3"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "Publisher" "ServerLab - remote.serverlab.cv"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "URLInfoAbout" "https://remote.serverlab.cv/"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "HelpLink" "https://remote.serverlab.cv/"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "InstallLocation" "$INSTDIR"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "DisplayIcon" "$INSTDIR\remote-agent.exe"
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "NoModify" 1
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote" "NoRepair" 1
SectionEnd

Section "Uninstall"
    SetShellVarContext all

    ExecWait '"$INSTDIR\remote-agent.exe" cleanup'

    Delete "$INSTDIR\remote-agent.exe"
    Delete "$INSTDIR\remote-input-agent.exe"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"

    ; $APPDATA with SetShellVarContext all is C:\ProgramData. The agent
    ; cleanup above already removed tasks/processes/config; remove the
    ; remaining binaries, logs and update staging.
    Delete "$APPDATA\Remote\device.json"
    Delete "$APPDATA\Remote\input.json"
    Delete "$APPDATA\Remote\input-active"
    Delete "$APPDATA\Remote\heartbeat.log"
    Delete "$APPDATA\Remote\update.log"
    Delete "$APPDATA\Remote\update-state.json"
    Delete "$APPDATA\Remote\remote-agent.exe"
    Delete "$APPDATA\Remote\remote-agent.exe.old"
    Delete "$APPDATA\Remote\remote-input-agent.exe"
    Delete "$APPDATA\Remote\remote-input-agent.exe.old"
    RMDir /r "$APPDATA\Remote\update"
    RMDir "$APPDATA\Remote"

    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Remote"
SectionEnd
