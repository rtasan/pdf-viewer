; インストーラーの設計図。`scripts/package.ps1`から、版と、配るファイルのフォルダを渡して使う。
; 入れる場所と登録の中身は、`scripts/install.ps1`と同じにする。

#define Name "pdf-viewer"
#define Exe "pdf-viewer.exe"
#define Key "Software\Classes\Applications\" + Exe
#define FolderKey "Software\Classes\Directory\shell\" + Name
#define InsideKey "Software\Classes\Directory\Background\shell\" + Name

[Setup]
; 更新のときに同じアプリだと分かるための番号。アプリの名前を変えても、これは変えない。
AppId={{6B0E4C1D-52B7-4F0E-9A57-3D8C1E7A2F94}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher=Ryo
AppPublisherURL=https://github.com/rtasan/pdf-viewer
VersionInfoVersion={#Version}
DefaultDirName={autopf}\{#Name}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableDirPage=yes
DisableProgramGroupPage=yes
WizardStyle=modern
ChangesAssociations=yes
RestartApplications=no
UninstallDisplayIcon={app}\{#Exe}
OutputBaseFilename={#Name}-{#Version}-setup

[Languages]
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\{#Name}"; Filename: "{app}\{#Exe}"

[Registry]
Root: HKCU; Subkey: "{#Key}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#Name}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "{#Key}\shell\open\command"; ValueType: string; ValueData: """{app}\{#Exe}"" ""%1"""
Root: HKCU; Subkey: "{#Key}\SupportedTypes"; ValueType: string; ValueName: ".pdf"; ValueData: ""
; フォルダの右クリックのメニュー。
Root: HKCU; Subkey: "{#FolderKey}"; ValueType: string; ValueData: "{#Name}で開く"; Flags: uninsdeletekey
Root: HKCU; Subkey: "{#FolderKey}"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#Exe}"""
Root: HKCU; Subkey: "{#FolderKey}\command"; ValueType: string; ValueData: """{app}\{#Exe}"" ""%1"""
; フォルダを開いた中の、何もない所の右クリックのメニュー。
Root: HKCU; Subkey: "{#InsideKey}"; ValueType: string; ValueData: "{#Name}で開く"; Flags: uninsdeletekey
Root: HKCU; Subkey: "{#InsideKey}"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#Exe}"""
Root: HKCU; Subkey: "{#InsideKey}\command"; ValueType: string; ValueData: """{app}\{#Exe}"" ""%V"""

[Run]
Filename: "{app}\{#Exe}"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent
