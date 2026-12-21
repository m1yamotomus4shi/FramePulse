; FramePulse installer (Inno Setup 6). Built by package.cmd from dist\FramePulse.
#define Version "0.1.0"

[Setup]
AppId={{7E2C9B4A-5D31-4F8E-9A06-C1B7E3D2F540}
AppName=FramePulse
AppVersion={#Version}
; Program Files only, with no folder choice: the app runs PresentMon with admin rights from its own folder,
; so that folder must not be writable by ordinary programs.
DefaultDirName={autopf}\FramePulse
DisableDirPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultGroupName=FramePulse
DisableProgramGroupPage=yes
OutputDir=..\dist
OutputBaseFilename=FramePulse-Setup-{#Version}
SetupIconFile=..\assets\icon\framepulse.ico
UninstallDisplayIcon={app}\FramePulse.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\dist\FramePulse\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{group}\FramePulse"; Filename: "{app}\FramePulse.exe"
Name: "{autodesktop}\FramePulse"; Filename: "{app}\FramePulse.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\FramePulse.exe"; Description: "Start FramePulse"; Flags: postinstall nowait skipifsilent runasoriginaluser
