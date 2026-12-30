; LumaView Windows Installer Script (Inno Setup 6+)
; Supports per-user (HKCU, no admin required) and all-users (HKLM) installs,
; full camera RAW + standard image Open With & Default Apps registration,
; and clean uninstallation.

#define MyAppName "LumaView 图片查看器"
#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#define MyAppPublisher "LumaView 开发团队"
#define MyAppExeName "lumaview.exe"
#define MyAppId "LumaView"

[Setup]
AppId={{8E74A2B1-5C3D-4F90-B12A-67E4D91C8F02}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppComments=原生 Windows 相机 RAW 与图片查看器
AppCopyright=Copyright (c) LumaView
VersionInfoDescription=LumaView 图片查看器安装程序
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\target\installer
OutputBaseFilename=LumaView-{#MyAppVersion}-Setup-x64
SetupIconFile=..\assets\icons\lumaview.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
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
#if FileExists(CompilerPath + "Languages\ChineseSimplified.isl")
Name: "chinesesimp"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "registerassoc"; Description: "注册右键「打开方式」与相机 RAW/图片默认程序支持"; GroupDescription: "系统集成"

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\icons\lumaview.ico"; DestDir: "{app}\assets"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
; Application Capabilities & RegisteredApplications (auto-targets HKCU or HKLM via HKA)
Root: HKA; Subkey: "Software\{#MyAppId}"; Flags: uninsdeletekeyifempty; Tasks: registerassoc
Root: HKA; Subkey: "Software\{#MyAppId}\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey; Tasks: registerassoc
Root: HKA; Subkey: "Software\{#MyAppId}\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "极速纯原生相机 RAW 与专业图片查看器"; Tasks: registerassoc
Root: HKA; Subkey: "Software\{#MyAppId}\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\{#MyAppExeName},0"; Tasks: registerassoc
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#MyAppId}"; ValueData: "Software\{#MyAppId}\Capabilities"; Flags: uninsdeletevalue; Tasks: registerassoc

; Shared ProgID for Open With & Default Apps
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image"; ValueType: string; ValueName: ""; ValueData: "{#MyAppName} 图像"; Flags: uninsdeletekey; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image\shell\open"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#MyAppName}"; Tasks: registerassoc
Root: HKA; Subkey: "Software\Classes\{#MyAppId}.Image\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: registerassoc

; Register OpenWithProgids + Capabilities\FileAssociations for all 39 supported extensions
#define RegisterExt(str Ext) \
  "Root: HKA; Subkey: ""Software\Classes\." + Ext + "\OpenWithProgids""; ValueType: none; ValueName: """ + MyAppId + ".Image""; Flags: uninsdeletevalue; Tasks: registerassoc" + NewLine + \
  "Root: HKA; Subkey: ""Software\" + MyAppId + "\Capabilities\FileAssociations""; ValueType: string; ValueName: ""." + Ext + """; ValueData: """ + MyAppId + ".Image""; Tasks: registerassoc"

; Standard & Modern Image Formats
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

; Camera Proprietary RAW Formats (Nikon, Sony, Canon, Fujifilm, DNG, Leica, OM/Olympus, Panasonic, Pentax, Hasselblad, Phase One, etc.)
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

; Video containers. The playback backend determines the actual codec support.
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
Filename: "{app}\{#MyAppExeName}"; Parameters: "--first-run-prompt"; Description: "启动 {#MyAppName} 并设置默认图片打开方式"; Flags: nowait postinstall skipifsilent runasoriginaluser
