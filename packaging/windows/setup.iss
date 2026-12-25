#ifndef Version
  #error Version is required
#endif
#ifndef Architecture
  #error Architecture is required
#endif
#ifndef PackageDir
  #error PackageDir is required
#endif
#ifndef OutputDir
  #error OutputDir is required
#endif
#if Architecture == "arm64"
  #define Allowed "arm64"
#else
  #define Allowed "x64os"
#endif

[Setup]
AppId={{AFDB706C-AF4A-4201-965F-495AFC94B56D}
AppName=BootWiz
AppVersion={#Version}
AppPublisher=BatchRouter
AppPublisherURL=https://batchrouter.com
AppSupportURL=https://github.com/BatchRouter/BootWiz/issues
AppUpdatesURL=https://github.com/BatchRouter/BootWiz/releases
DefaultDirName={localappdata}\Programs\BootWiz
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=no
UninstallDisplayIcon={app}\bootwiz.exe
PrivilegesRequired=lowest
ArchitecturesAllowed={#Allowed}
ArchitecturesInstallIn64BitMode={#Allowed}
CloseApplications=yes
RestartApplications=no
SetupIconFile=..\..\assets\bootwiz.ico
OutputDir={#OutputDir}
OutputBaseFilename=bootwiz-windows-{#Architecture}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\BootWiz"; Filename: "{app}\bootwiz.exe"; WorkingDir: "{app}"

[Run]
Filename: "{app}\bootwiz.exe"; Description: "Open BootWiz"; Flags: nowait postinstall skipifsilent
