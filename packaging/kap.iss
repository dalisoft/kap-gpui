; The installer for Windows, made with Inno Setup 6 by scripts/package.sh:
; ISCC /DVersion=<version> /DSource=<folder with Kap.exe> /O<output folder> /F<file name> packaging\kap.iss
; It installs for the current user only, so it needs no administrator.

[Setup]
; Never change it: updates and winget find the installed Kap with it.
AppId=com.dalisoft.kap.gpui
AppName=Kap
AppVersion={#Version}
AppVerName=Kap {#Version}
AppPublisher=Davlatjon Shavkatov
AppPublisherURL=https://github.com/dalisoft/kap-gpui
AppSupportURL=https://github.com/dalisoft/kap-gpui/issues
VersionInfoVersion={#Version}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DefaultDirName={autopf}\Kap
DisableProgramGroupPage=yes
DisableDirPage=auto
; Kap lives in the tray and doesn't close by itself when it is asked to.
CloseApplications=force
RestartApplications=no
SetupIconFile=kap.ico
UninstallDisplayIcon={app}\kap.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[InstallDelete]
; A new version of FFmpeg has libraries with other names.
Type: files; Name: "{app}\*.dll"

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion
Source: "kap.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Kap"; Filename: "{app}\Kap.exe"; IconFilename: "{app}\kap.ico"

[Registry]
; Kap makes these itself. They only have to go with it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Kap"; ValueType: none; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\kap"; ValueType: none; Flags: dontcreatekey uninsdeletekey

[Run]
Filename: "{app}\Kap.exe"; Description: "{cm:LaunchProgram,Kap}"; Flags: nowait postinstall skipifsilent
