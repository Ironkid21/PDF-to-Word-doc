; Build: ISCC /DSource=<package folder> /DRedist=<vc_redist.x64.exe> pdf-to-word.iss
[Setup]
AppName=PDF to Word
AppVersion=0.1.0
AppPublisher=Muthukumar
SetupIconFile=..\pdf_converter\assets\icon\app.ico
UninstallDisplayIcon={app}\PdfConverter.exe
DefaultDirName={autopf}\PDF to Word
DefaultGroupName=PDF to Word
OutputBaseFilename=PDF-to-Word-Setup
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
Compression=lzma2
SolidCompression=yes

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion
Source: "{#Redist}"; DestDir: "{tmp}"; DestName: "vc_redist.x64.exe"; Flags: deleteafterinstall

[Icons]
Name: "{group}\PDF to Word"; Filename: "{app}\PdfConverter.exe"
Name: "{autodesktop}\PDF to Word"; Filename: "{app}\PdfConverter.exe"

[Run]
; The Microsoft runtime installer skips itself when already present.
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Microsoft runtime..."; Flags: waituntilterminated
; Let LAN clients reach a host on private and domain networks.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""PDF to Word LAN"" dir=in action=allow program=""{app}\PdfConverter.exe"" enable=yes profile=private,domain"; Flags: runhidden
Filename: "{app}\PdfConverter.exe"; Description: "Start PDF to Word"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""PDF to Word LAN"""; Flags: runhidden; RunOnceId: "firewall"
