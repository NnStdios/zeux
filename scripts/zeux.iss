; Zeux's installer for Windows (.github/workflows/release.yml makes it from dist\zeux-windows, with
; Inno Setup: https://jrsoftware.org/isinfo.php). It's for one user and asks for no administrator:
; Zeux updates itself (src/update.rs), so it has to be somewhere it can write.
;   ISCC.exe /DVersion=0.0.3 scripts\zeux.iss

#ifndef Version
  #define Version "0"
#endif

[Setup]
; (what Windows knows it by: never change it)
AppId={{6E0A4E0B-5C0B-4B43-9C3E-2A6D0F7E5B1C}
AppName=Zeux
AppVersion={#Version}
AppVerName=Zeux
AppPublisher=NnStdios
AppPublisherURL=https://github.com/NnStdios/zeux
DefaultDirName={localappdata}\Programs\Zeux
; (always its own folder: uninstalling takes the whole of it)
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
CloseApplications=force
RestartApplications=no
SetupIconFile=..\ui\icons\zeux.ico
UninstallDisplayIcon={app}\zeux.exe
UninstallDisplayName=Zeux
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
OutputDir=..\dist
OutputBaseFilename=zeux-windows-setup

[Tasks]
Name: desktopicon; Description: "Put Zeux on the desktop"

[InstallDelete]
; (an update that waited: what's installed now is newer or meant)
Type: filesandordirs; Name: "{app}\.update"

[Files]
Source: "..\dist\zeux-windows\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Zeux"; Filename: "{app}\zeux.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Zeux"; Filename: "{app}\zeux.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\zeux.exe"; Description: "Open Zeux"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; what updates brought. Accounts and settings (%LOCALAPPDATA%\Zeux) stay
Type: filesandordirs; Name: "{app}"
