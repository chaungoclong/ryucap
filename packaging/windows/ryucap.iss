#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\x86_64-pc-windows-msvc\release\ryucap.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\release-assets"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "ryucap-v0.1.0-x86_64-setup"
#endif

[Setup]
AppId={{8F5E3F4A-5B2E-4C19-9D7A-2E7B1C9E4F01}
AppName=RyuCap
AppVersion={#AppVersion}
AppPublisher=RyuCap
DefaultDirName={autopf}\RyuCap
DefaultGroupName=RyuCap
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\..\assets\icons\ryucap.ico
UninstallDisplayIcon={app}\ryucap.exe
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional options:"; Flags: unchecked
Name: "autostart"; Description: "Run RyuCap at Windows startup"; GroupDescription: "Additional options:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "ryucap.exe"; Flags: ignoreversion

[Icons]
Name: "{group}\RyuCap"; Filename: "{app}\ryucap.exe"
Name: "{autodesktop}\RyuCap"; Filename: "{app}\ryucap.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "RyuCap"; ValueData: """{app}\ryucap.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\ryucap.exe"; Description: "Launch RyuCap"; Flags: nowait postinstall skipifsilent
