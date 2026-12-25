; Per-user Windows installer for Wi-Fi Switcheroo (no admin privileges required).
; Built in CI via Inno Setup 6 (`ISCC.exe`):
;   ISCC /DMyAppVersion=0.1.0 /DMyExePath=target\release\wifi-switcheroo.exe /DMyOutputDir=dist /DMyOutputBaseFilename=wifi-switcheroo-x64-setup installer\wifi-switcheroo.iss

#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#ifndef MyExePath
  #define MyExePath "..\target\release\wifi-switcheroo.exe"
#endif
#ifndef MyOutputDir
  #define MyOutputDir "..\dist"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "wifi-switcheroo-x64-setup"
#endif

[Setup]
AppId={{6F3A9D24-8E15-4C6B-A72E-3D9B5F1C8E04}
AppName=Wi-Fi Switcheroo
AppVersion={#MyAppVersion}
AppVerName=Wi-Fi Switcheroo {#MyAppVersion}
AppPublisher=jateez
AppPublisherURL=https://github.com/jateez/wifi-switcheroo
AppSupportURL=https://github.com/jateez/wifi-switcheroo/issues
DefaultDirName={localappdata}\Programs\WifiSwitcheroo
DefaultGroupName=Wi-Fi Switcheroo
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#MyOutputDir}
OutputBaseFilename={#MyOutputBaseFilename}
SetupIconFile=..\crates\app\assets\icon.ico
UninstallDisplayIcon={app}\wifi-switcheroo.exe
UninstallDisplayName=Wi-Fi Switcheroo
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start with Windows in the system tray"; GroupDescription: "Startup:"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#MyExePath}"; DestDir: "{app}"; DestName: "wifi-switcheroo.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Wi-Fi Switcheroo"; Filename: "{app}\wifi-switcheroo.exe"; WorkingDir: "{app}"; Comment: "Automatic Wi-Fi switching per app and browser URL"
Name: "{autodesktop}\Wi-Fi Switcheroo"; Filename: "{app}\wifi-switcheroo.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\wifi-switcheroo.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\wifi-switcheroo.exe"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\wifi-switcheroo.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "WifiSwitcheroo"; ValueData: """{app}\wifi-switcheroo.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\wifi-switcheroo.exe"; Description: "Launch Wi-Fi Switcheroo"; Flags: nowait postinstall skipifsilent
