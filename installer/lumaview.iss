; Aperturea Windows 中文安装脚本（Inno Setup 6+）
; 支持单用户免管理员权限（HKCU）与全用户（HKLM）安装，
; 直接注册相机 RAW、常规图片与主流视频容器的右键「打开方式」与文件关联，并支持干净卸载。

#define MyAppName "Aperturea 图片查看器"
#ifndef MyAppVersion
  #define MyAppVersion "1.5.1"
#endif
#define MyAppPublisher "Aperturea 开发团队"
#define MyAppExeName "lumaview.exe"
#define MyAppId "LumaView"
#define MyAppAumid "Aperturea.ImageViewer"

[Setup]
AppId={{8E74A2B1-5C3D-4F90-B12A-67E4D91C8F02}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppComments=极速原生 Windows 相机 RAW、图片与流式视频查看器
AppCopyright=版权所有 (C) Aperturea 开发团队
VersionInfoDescription=Aperturea 图片查看器安装程序
VersionInfoProductName={#MyAppName}
VersionInfoCompany={#MyAppPublisher}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
UninstallDisplayName={#MyAppName}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\target\installer
OutputBaseFilename=Aperturea-{#MyAppVersion}-Setup-x64
SetupIconFile=..\assets\icons\aperturea.ico
UninstallDisplayIcon={app}\{#MyAppExeName},0
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes
CloseApplications=yes
CloseApplicationsFilter=*.exe
RestartApplications=no

[Languages]
Name: "chinesesimp"; MessagesFile: "ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式(&D)"; GroupDescription: "附加快捷方式："; Flags: unchecked
Name: "registerassoc"; Description: "直接注册右键「打开方式」与相机 RAW / 图片 / 视频文件关联"; GroupDescription: "系统集成："

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\{#MyAppExeName}"; IconIndex: 0; AppUserModelID: "{#MyAppAumid}"
Name: "{group}\卸载 {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\{#MyAppExeName}"; IconIndex: 0; AppUserModelID: "{#MyAppAumid}"; Tasks: desktopicon

[Registry]
; 应用能力声明与系统注册表入口（自动随安装模式写入 HKCU 或 HKLM）
Root: HKA; Subkey: "Software\{#MyAppId}"; Flags: uninsdeletekeyifempty; Tasks: registerassoc
Root: HKA; Subkey: "Software\{#MyAppId}\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey; Tasks: registerassoc
Root: HKA; Subkey: "Software\{#MyAppId}\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "极速纯原生相机 RAW、图片与流式视频查看器"; Tasks: registerassoc
Root: HKA; Subkey: "Software\{#MyAppId}\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\{#MyAppExeName},0"; Tasks: registerassoc
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#MyAppId}"; ValueData: "Software\{#MyAppId}\Capabilities"; Flags: uninsdeletevalue; Tasks: registerassoc

; Applications\lumaview.exe 声明（确保系统「选择其他应用」始终显示中文品牌名与图标）
Root: HKA; Subkey: "Software\Classes\Applications\{#MyAppExeName}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\Applications\{#MyAppExeName}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\Applications\{#MyAppExeName}\shell\open"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#MyAppName}"; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\Applications\{#MyAppExeName}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: registerassoc

; 共享 ProgID（支持右键打开方式与未锁定扩展名直接默认打开）
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image"; ValueType: string; ValueName: ""; ValueData: "Aperturea 媒体文件"; Flags: uninsdeletekey; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image\shell\open"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#MyAppName}"; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: registerassoc

; 为所有支持格式写入未锁定默认关联、OpenWithProgids、Capabilities\FileAssociations 与 Applications\SupportedTypes
#define RegisterExt(str Ext) \
  "Root: HKA; Subkey: ""Software\Classes\." + Ext + """; ValueType: string; ValueName: """"; ValueData: """ + MyAppId + ".Image""; Flags: createvalueifdoesntexist uninsdeletevalue; Tasks: registerassoc" + NewLine + \
  "Root: HKA; Subkey: ""Software\Classes\." + Ext + "\OpenWithProgids""; ValueType: none; ValueName: """ + MyAppId + ".Image""; Flags: uninsdeletevalue; Tasks: registerassoc" + NewLine + \
  "Root: HKA; Subkey: ""Software\" + MyAppId + "\Capabilities\FileAssociations""; ValueType: string; ValueName: ""." + Ext + """; ValueData: """ + MyAppId + ".Image""; Tasks: registerassoc" + NewLine + \
  "Root: HKA; Subkey: ""Software\Classes\Applications\" + MyAppExeName + "\SupportedTypes""; ValueType: none; ValueName: ""." + Ext + """; Tasks: registerassoc"

; 常规与现代图片格式
#emit RegisterExt("jpg")
#emit RegisterExt("jpeg")
#emit RegisterExt("png")
#emit RegisterExt("webp")
#emit RegisterExt("gif")
#emit RegisterExt("bmp")
#emit RegisterExt("tif")
#emit RegisterExt("tiff")
#emit RegisterExt("ico")
#emit RegisterExt("qoi")
#emit RegisterExt("tga")
#emit RegisterExt("jxl")
#emit RegisterExt("svg")
#emit RegisterExt("heic")
#emit RegisterExt("hif")

; 主流相机 RAW 格式（尼康、索尼、佳能、富士、徕卡、奥林巴斯、松下、宾得、哈苏、飞思等）
#emit RegisterExt("nef")
#emit RegisterExt("nrw")
#emit RegisterExt("arw")
#emit RegisterExt("sr2")
#emit RegisterExt("srf")
#emit RegisterExt("cr3")
#emit RegisterExt("cr2")
#emit RegisterExt("crw")
#emit RegisterExt("raf")
#emit RegisterExt("dng")
#emit RegisterExt("raw")
#emit RegisterExt("rwl")
#emit RegisterExt("orf")
#emit RegisterExt("ori")
#emit RegisterExt("rw2")
#emit RegisterExt("pef")
#emit RegisterExt("3fr")
#emit RegisterExt("fff")
#emit RegisterExt("iiq")
#emit RegisterExt("srw")
#emit RegisterExt("kdc")
#emit RegisterExt("erf")
#emit RegisterExt("mrw")
#emit RegisterExt("x3f")

; 主流视频容器格式
#emit RegisterExt("mp4")
#emit RegisterExt("m4v")
#emit RegisterExt("mov")
#emit RegisterExt("qt")
#emit RegisterExt("mkv")
#emit RegisterExt("webm")
#emit RegisterExt("avi")
#emit RegisterExt("ts")
#emit RegisterExt("mts")
#emit RegisterExt("m2ts")
#emit RegisterExt("m2t")
#emit RegisterExt("mpg")
#emit RegisterExt("mpeg")
#emit RegisterExt("vob")
#emit RegisterExt("3gp")
#emit RegisterExt("3g2")
#emit RegisterExt("ogv")
#emit RegisterExt("mxf")
#emit RegisterExt("wmv")
#emit RegisterExt("asf")
#emit RegisterExt("flv")
#emit RegisterExt("f4v")
#emit RegisterExt("braw")
#emit RegisterExt("r3d")

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "立即启动 {#MyAppName}"; Flags: nowait postinstall skipifsilent runasoriginaluser; Tasks: registerassoc
Filename: "{app}\{#MyAppExeName}"; Parameters: "--first-run-prompt"; Description: "启动 {#MyAppName} 并设置文件关联"; Flags: nowait postinstall skipifsilent runasoriginaluser; Tasks: not registerassoc