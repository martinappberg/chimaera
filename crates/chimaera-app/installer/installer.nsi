; chimaera's Windows installer: Tauri's NSIS template (tauri-bundler 2.10.3,
; as shipped in @tauri-apps/cli 2.12.3) with a one-click run on top. Every
; change from upstream carries a "chimaera:" comment. The base is
; crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi at tag
; tauri-bundler-v2.10.3 of tauri-apps/tauri; diff this file against it to see
; the whole fork. update.rs's tests fail when package-lock.json moves to
; another CLI: diff that base against the new upstream template
; (`node scripts/nsis-upstream.mjs` prints the installed CLI's) and carry the
; changes over before bumping the versions above.
;
; A double-click (no /P, no /S) runs Tauri's passive path, the one the updater
; already uses: no pages, a progress window that closes itself, an existing
; install updated in place. The run then opens the app and waits for its
; window. installer/window.nsh (the hooks include) restyles the window;
; installer/English.nsh holds the words.
Unicode true
ManifestDPIAware true
; Add in `dpiAwareness` `PerMonitorV2` to manifest for Windows 10 1607+ (note this should not affect lower versions since they should be able to ignore this and pick up `dpiAware` `true` set by `ManifestDPIAware true`)
; Currently undocumented on NSIS's website but is in the Docs folder of source tree, see
; https://github.com/kichik/nsis/blob/5fc0b87b819a9eec006df4967d08e522ddd651c9/Docs/src/attributes.but#L286-L300
; https://github.com/tauri-apps/tauri/pull/10106
ManifestDPIAwareness PerMonitorV2

!if "{{compression}}" == "none"
  SetCompress off
!else
  ; Set the compression algorithm. We default to LZMA.
  SetCompressor /SOLID "{{compression}}"
!endif

; Keep above !include to stay ahead of any plugin command
; see https://github.com/tauri-apps/tauri/pull/15422#discussion_r3289239624
{{#if signed_plugins_path}}
!addplugindir "{{signed_plugins_path}}"
{{/if}}

!include MUI2.nsh
!include FileFunc.nsh
!include x64.nsh
!include WordFunc.nsh
!include "utils.nsh"
!include "FileAssociation.nsh"
!include "Win\COM.nsh"
!include "Win\Propkey.nsh"
!include "Win\RestartManager.nsh"
!include "StrFunc.nsh"
${StrCase}
${StrLoc}

{{#if installer_hooks}}
!include "{{installer_hooks}}"
{{/if}}

!define WEBVIEW2APPGUID "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"

!define MANUFACTURER "{{manufacturer}}"
!define PRODUCTNAME "{{product_name}}"
!define VERSION "{{version}}"
!define VERSIONWITHBUILD "{{version_with_build}}"
!define HOMEPAGE "{{homepage}}"
!define INSTALLMODE "{{install_mode}}"
!define LICENSE "{{license}}"
!define INSTALLERICON "{{installer_icon}}"
!define SIDEBARIMAGE "{{sidebar_image}}"
!define HEADERIMAGE "{{header_image}}"
!define UNINSTALLERICON "{{uninstaller_icon}}"
!define UNINSTALLERHEADERIMAGE "{{uninstaller_header_image}}"
!define MAINBINARYNAME "{{main_binary_name}}"
!define MAINBINARYSRCPATH "{{main_binary_path}}"
!define BUNDLEID "{{bundle_id}}"
!define COPYRIGHT "{{copyright}}"
!define OUTFILE "{{out_file}}"
!define ARCH "{{arch}}"
!define ADDITIONALPLUGINSPATH "{{additional_plugins_path}}"
!define ALLOWDOWNGRADES "{{allow_downgrades}}"
!define DISPLAYLANGUAGESELECTOR "{{display_language_selector}}"
!define INSTALLWEBVIEW2MODE "{{install_webview2_mode}}"
!define WEBVIEW2INSTALLERARGS "{{webview2_installer_args}}"
!define WEBVIEW2BOOTSTRAPPERPATH "{{webview2_bootstrapper_path}}"
!define WEBVIEW2INSTALLERPATH "{{webview2_installer_path}}"
!define MINIMUMWEBVIEW2VERSION "{{minimum_webview2_version}}"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"
!define MANUKEY "Software\${MANUFACTURER}"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define UNINSTALLERSIGNCOMMAND "{{uninstaller_sign_cmd}}"
!define ESTIMATEDSIZE "{{estimated_size}}"
!define STARTMENUFOLDER "{{start_menu_folder}}"

Var PassiveMode
Var UpdateMode
Var NoShortcutMode
Var WixMode
Var OldMainBinaryName
; chimaera: 1 for a run with neither /P nor /S (a double-click); see .onInit.
Var OneClick
Var ChimaeraPassive
Var ChimaeraDaemon
; chimaera: 1 when chimaera was already installed (a reinstall or an upgrade).
Var Reinstall
; chimaera: the old exe's aside name while the new one is not yet written;
; ChimaeraRestoreAside puts it back.
Var ChimaeraAside

Name "${PRODUCTNAME}"
BrandingText "${COPYRIGHT}"
OutFile "${OUTFILE}"

; We don't actually use this value as default install path,
; it's just for nsis to append the product name folder in the directory selector
; https://nsis.sourceforge.io/Reference/InstallDir
!define PLACEHOLDER_INSTALL_DIR "placeholder\${PRODUCTNAME}"
InstallDir "${PLACEHOLDER_INSTALL_DIR}"

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${PRODUCTNAME}"
VIAddVersionKey "LegalCopyright" "${COPYRIGHT}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

# additional plugins
!addplugindir "${ADDITIONALPLUGINSPATH}"

; Uninstaller signing command
!if "${UNINSTALLERSIGNCOMMAND}" != ""
  !uninstfinalize '${UNINSTALLERSIGNCOMMAND}'
!endif

; Handle install mode, `perUser`, `perMachine` or `both`
!if "${INSTALLMODE}" == "perMachine"
  RequestExecutionLevel admin
!endif

!if "${INSTALLMODE}" == "currentUser"
  RequestExecutionLevel user
!endif

!if "${INSTALLMODE}" == "both"
  !define MULTIUSER_MUI
  !define MULTIUSER_INSTALLMODE_INSTDIR "${PRODUCTNAME}"
  !define MULTIUSER_INSTALLMODE_COMMANDLINE
  !if "${ARCH}" == "x64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !else if "${ARCH}" == "arm64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !endif
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${UNINSTKEY}"
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "CurrentUser"
  !define MULTIUSER_INSTALLMODEPAGE_SHOWUSERNAME
  !define MULTIUSER_INSTALLMODE_FUNCTION RestorePreviousInstallLocation
  !define MULTIUSER_EXECUTIONLEVEL Highest
  !include MultiUser.nsh
!endif

; Installer icon
!if "${INSTALLERICON}" != ""
  !define MUI_ICON "${INSTALLERICON}"
!endif

; Installer sidebar image
!if "${SIDEBARIMAGE}" != ""
  !define MUI_WELCOMEFINISHPAGE_BITMAP "${SIDEBARIMAGE}"
!endif

; Enable header images for installer and uninstaller pages when either image is configured.
!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
!else if "${UNINSTALLERHEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
!endif

; Installer header image
!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE_BITMAP "${HEADERIMAGE}"
!endif

; Uninstaller header image
!if "${UNINSTALLERHEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE_UNBITMAP "${UNINSTALLERHEADERIMAGE}"
!endif

; Uninstaller icon
!if "${UNINSTALLERICON}" != ""
  !define MUI_UNICON "${UNINSTALLERICON}"
!endif

; Define registry key to store installer language
!define MUI_LANGDLL_REGISTRY_ROOT "HKCU"
!define MUI_LANGDLL_REGISTRY_KEY "${MANUPRODUCTKEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Installer Language"

; Installer pages, must be ordered as they appear
;
; chimaera: every run is passive or silent (.onInit), so each page below but the
; progress page (7) skips itself; they stay to keep the fork's diff small.
; 1. Welcome Page
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_WELCOME

; 2. License Page (if defined)
!if "${LICENSE}" != ""
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MUI_PAGE_LICENSE "${LICENSE}"
!endif

; 3. Install mode (if it is set to `both`)
!if "${INSTALLMODE}" == "both"
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MULTIUSER_PAGE_INSTALLMODE
!endif

; 4. Custom page to ask user if he wants to reinstall/uninstall
;    only if a previous installation was detected
Var ReinstallPageCheck
Page custom PageReinstall PageLeaveReinstall
Function PageReinstall
  ; Uninstall previous WiX installation if exists.
  ;
  ; A WiX installer stores the installation info in registry
  ; using a UUID and so we have to loop through all keys under
  ; `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall`
  ; and check if `DisplayName` and `Publisher` keys match ${PRODUCTNAME} and ${MANUFACTURER}
  ;
  ; This has a potential issue that there maybe another installation that matches
  ; our ${PRODUCTNAME} and ${MANUFACTURER} but wasn't installed by our WiX installer,
  ; however, this should be fine since the user will have to confirm the uninstallation
  ; and they can chose to abort it if doesn't make sense.
  StrCpy $0 0
  wix_loop:
    EnumRegKey $1 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall" $0
    StrCmp $1 "" wix_loop_done ; Exit loop if there is no more keys to loop on
    IntOp $0 $0 + 1
    ReadRegStr $R0 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "DisplayName"
    ReadRegStr $R1 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "Publisher"
    StrCmp "$R0$R1" "${PRODUCTNAME}${MANUFACTURER}" 0 wix_loop
    ReadRegStr $R0 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "UninstallString"
    ${StrCase} $R1 $R0 "L"
    ${StrLoc} $R0 $R1 "msiexec" ">"
    StrCmp $R0 0 0 wix_loop_done
    StrCpy $WixMode 1
    StrCpy $R6 "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1"
    Goto compare_version
  wix_loop_done:

  ; Check if there is an existing installation, if not, abort the reinstall page
  ReadRegStr $R0 SHCTX "${UNINSTKEY}" ""
  ReadRegStr $R1 SHCTX "${UNINSTKEY}" "UninstallString"
  ${IfThen} "$R0$R1" == "" ${|} Abort ${|}

  ; Compare this installar version with the existing installation
  ; and modify the messages presented to the user accordingly
  compare_version:
  StrCpy $R4 "$(older)"
  ${If} $WixMode = 1
    ReadRegStr $R0 HKLM "$R6" "DisplayVersion"
  ${Else}
    ReadRegStr $R0 SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${EndIf}
  ${IfThen} $R0 == "" ${|} StrCpy $R4 "$(unknown)" ${|}

  nsis_tauri_utils::SemverCompare "${VERSION}" $R0
  Pop $R0
  ; Reinstalling the same version
  ${If} $R0 = 0
    StrCpy $R1 "$(alreadyInstalledLong)"
    StrCpy $R2 "$(addOrReinstall)"
    StrCpy $R3 "$(uninstallApp)"
    !insertmacro MUI_HEADER_TEXT "$(alreadyInstalled)" "$(chooseMaintenanceOption)"
  ; Upgrading
  ${ElseIf} $R0 = 1
    StrCpy $R1 "$(olderOrUnknownVersionInstalled)"
    StrCpy $R2 "$(uninstallBeforeInstalling)"
    StrCpy $R3 "$(dontUninstall)"
    !insertmacro MUI_HEADER_TEXT "$(alreadyInstalled)" "$(choowHowToInstall)"
  ; Downgrading
  ${ElseIf} $R0 = -1
    StrCpy $R1 "$(newerVersionInstalled)"
    StrCpy $R2 "$(uninstallBeforeInstalling)"
    !if "${ALLOWDOWNGRADES}" == "true"
      StrCpy $R3 "$(dontUninstall)"
    !else
      StrCpy $R3 "$(dontUninstallDowngrade)"
    !endif
    !insertmacro MUI_HEADER_TEXT "$(alreadyInstalled)" "$(choowHowToInstall)"
  ${Else}
    Abort
  ${EndIf}

  ; Skip showing the page if passive
  ;
  ; Note that we don't call this earlier at the beginning
  ; of this function because we need to populate some variables
  ; related to current installed version if detected and whether
  ; we are downgrading or not.
  ${If} $PassiveMode = 1
    Call PageLeaveReinstall
  ${Else}
    nsDialogs::Create 1018
    Pop $R4
    ${IfThen} $(^RTL) = 1 ${|} nsDialogs::SetRTL $(^RTL) ${|}

    ${NSD_CreateLabel} 0 0 100% 24u $R1
    Pop $R1

    ${NSD_CreateRadioButton} 30u 50u -30u 8u $R2
    Pop $R2
    ${NSD_OnClick} $R2 PageReinstallUpdateSelection

    ${NSD_CreateRadioButton} 30u 70u -30u 8u $R3
    Pop $R3
    ; Disable this radio button if downgrading and downgrades are disabled
    !if "${ALLOWDOWNGRADES}" == "false"
      ${IfThen} $R0 = -1 ${|} EnableWindow $R3 0 ${|}
    !endif
    ${NSD_OnClick} $R3 PageReinstallUpdateSelection

    ; Check the first radio button if this the first time
    ; we enter this page or if the second button wasn't
    ; selected the last time we were on this page
    ${If} $ReinstallPageCheck <> 2
      SendMessage $R2 ${BM_SETCHECK} ${BST_CHECKED} 0
    ${Else}
      SendMessage $R3 ${BM_SETCHECK} ${BST_CHECKED} 0
    ${EndIf}

    ${NSD_SetFocus} $R2
    nsDialogs::Show
  ${EndIf}
FunctionEnd
Function PageReinstallUpdateSelection
  ${NSD_GetState} $R2 $R1
  ${If} $R1 == ${BST_CHECKED}
    StrCpy $ReinstallPageCheck 1
  ${Else}
    StrCpy $ReinstallPageCheck 2
  ${EndIf}
FunctionEnd
Function PageLeaveReinstall
  ${NSD_GetState} $R2 $R1

  ; If migrating from Wix, always uninstall
  ${If} $WixMode = 1
    Goto reinst_uninstall
  ${EndIf}

  ; In update mode, always proceeds without uninstalling
  ; chimaera: and so does a double-click, whatever version is there: it
  ; installs over it, as the updater does.
  ${If} $UpdateMode = 1
  ${OrIf} $OneClick = 1
    Goto reinst_done
  ${EndIf}

  ; $R0 holds whether same(0)/upgrading(1)/downgrading(-1) version
  ; $R1 holds the radio buttons state:
  ;   1 => first choice was selected
  ;   0 => second choice was selected
  ${If} $R0 = 0 ; Same version, proceed
    ${If} $R1 = 1              ; User chose to add/reinstall
      Goto reinst_done
    ${Else}                    ; User chose to uninstall
      Goto reinst_uninstall
    ${EndIf}
  ${ElseIf} $R0 = 1 ; Upgrading
    ${If} $R1 = 1              ; User chose to uninstall
      Goto reinst_uninstall
    ${Else}
      Goto reinst_done         ; User chose NOT to uninstall
    ${EndIf}
  ${ElseIf} $R0 = -1 ; Downgrading
    ${If} $R1 = 1              ; User chose to uninstall
      Goto reinst_uninstall
    ${Else}
      Goto reinst_done         ; User chose NOT to uninstall
    ${EndIf}
  ${EndIf}

  reinst_uninstall:
    HideWindow
    ClearErrors

    ${If} $WixMode = 1
      ReadRegStr $R1 HKLM "$R6" "UninstallString"
      ExecWait '$R1' $0
    ${Else}
      ReadRegStr $4 SHCTX "${MANUPRODUCTKEY}" ""
      ReadRegStr $R1 SHCTX "${UNINSTKEY}" "UninstallString"
      ${IfThen} $UpdateMode = 1 ${|} StrCpy $R1 "$R1 /UPDATE" ${|} ; append /UPDATE
      ${IfThen} $PassiveMode = 1 ${|} StrCpy $R1 "$R1 /P" ${|} ; append /P
      StrCpy $R1 "$R1 _?=$4" ; append uninstall directory
      ExecWait '$R1' $0
    ${EndIf}

    BringToFront

    ${IfThen} ${Errors} ${|} StrCpy $0 2 ${|} ; ExecWait failed, set fake exit code

    ${If} $0 <> 0
    ${OrIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      ; User cancelled wix uninstaller? return to select un/reinstall page
      ${If} $WixMode = 1
      ${AndIf} $0 = 1602
        Abort
      ${EndIf}

      ; User cancelled NSIS uninstaller? return to select un/reinstall page
      ${If} $0 = 1
        Abort
      ${EndIf}

      ; Other errors? show generic error message and return to select un/reinstall page
      MessageBox MB_ICONEXCLAMATION "$(unableToUninstall)"
      Abort
    ${EndIf}

    ; The NSIS uninstaller was run in place (`_?=`), so it cannot delete itself
    ; and the install directory, clean them up here once the uninstall succeeded
    ; https://nsis.sourceforge.io/Docs/Chapter3.html#:~:text=path%20contains%20spaces.-,3.2.3%20Examples,-installer.exe%20/NCRC
    ${If} $WixMode = 0
    ${AndIf} $4 != ""
      Delete "$4\uninstall.exe"
      RMDir "$4"
    ${EndIf}
  reinst_done:
FunctionEnd

; 5. Choose install directory page
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_DIRECTORY

; 6. Start menu shortcut page
Var AppStartMenuFolder
!if "${STARTMENUFOLDER}" != ""
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !define MUI_STARTMENUPAGE_DEFAULTFOLDER "${STARTMENUFOLDER}"
!else
  !define MUI_PAGE_CUSTOMFUNCTION_PRE Skip
!endif
!insertmacro MUI_PAGE_STARTMENU Application $AppStartMenuFolder

; 7. Installation page
; chimaera: the compact progress view (window.nsh).
!define MUI_PAGE_CUSTOMFUNCTION_SHOW ChimaeraProgressShow
!insertmacro MUI_PAGE_INSTFILES

; 8. Finish page
;
; Don't auto jump to finish page after installation page,
; because the installation page has useful info that can be used debug any issues with the installer.
!define MUI_FINISHPAGE_NOAUTOCLOSE
; Use show readme button in the finish page as a button create a desktop shortcut
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(createDesktop)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateOrUpdateDesktopShortcut
; Show run app after installation.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION RunMainBinary
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_FINISH

Function RunMainBinary
  nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
FunctionEnd

; chimaera: opens the app as the person who ran Setup (not elevated), then
; keeps this window until one of the app's windows shows, at most 10 s, so the
; hand-off has no gap where nothing is on screen.
Function ChimaeraOpenApp
  Push "$(chimaeraOpening)"
  Call ChimaeraSetStatus
  Call RunMainBinary
  StrCpy $R9 0
  ${Do}
    Sleep 250
    IntOp $R9 $R9 + 1
    Call ChimaeraAppWindowShown
    Pop $R8
    ${If} $R8 = 1
    ${OrIf} $R9 >= 40
      ${ExitDo}
    ${EndIf}
  ${Loop}
FunctionEnd

; chimaera: pushes 1 when a visible Tauri window belongs to the installed exe,
; else 0. "Tauri Window" is the class every Tauri app's windows share
; (tauri-runtime-wry), so the owning process's image path decides. Uses $0-$5.
Function ChimaeraAppWindowShown
  StrCpy $0 0
  StrCpy $5 0
  ${Do}
    System::Call 'user32::FindWindowExW(p 0, p r0, w "Tauri Window", p 0) p .r0'
    ${If} $0 = 0
      ${ExitDo}
    ${EndIf}
    System::Call "user32::IsWindowVisible(p r0) i .r1"
    ${If} $1 <> 0
      System::Call "user32::GetWindowThreadProcessId(p r0, *i .r2)"
      ; PROCESS_QUERY_LIMITED_INFORMATION
      System::Call "kernel32::OpenProcess(i 0x1000, i 0, i r2) p .r3"
      ${If} $3 <> 0
        System::Call "kernel32::QueryFullProcessImageNameW(p r3, i 0, w .r4, *i ${NSIS_MAX_STRLEN})"
        System::Call "kernel32::CloseHandle(p r3)"
        ${If} $4 == "$INSTDIR\${MAINBINARYNAME}.exe"
          StrCpy $5 1
          ${ExitDo}
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${Loop}
  Push $5
FunctionEnd

; chimaera: the daemon is this same exe (chimaera.exe --daemon). Before
; Restart Manager's hard close, it is asked to stop the way the app's updater
; asks (daemon.rs: POST /api/v1/stop with its manifest's token, so its
; sessions are handed off to the next start), and terminated after 10 s only
; if it is still alive. A daemon counts only when its process runs from this
; install's folder: dev daemons from checkouts share ~\.chimaera-dev and are
; never touched. Finding one is native (the manifest's pid, the process's
; image path), so a run with no daemon starts no PowerShell; the stop is a
; hidden PowerShell that reads the manifest itself, so the token is never on a
; command line or in any output.
;
; The script is a file, but PowerShell never runs it as one: a person's own
; execution policy would refuse an unsigned script file, while it governs no
; -EncodedCommand text. A Group Policy that allows only signed scripts (or
; none) is respected instead: then no PowerShell runs at all
; (ChimaeraPolicyRefuses), and the close below, keyed on $INSTDIR\chimaera.exe
; as upstream, is what stops the daemon. A daemon whose image an earlier
; install renamed aside (chimaera.exe.old-*) does not hold that file, so it is
; left running: the new exe is written beside it, its old file outlives the
; install or uninstall, and after an install the app's next start replaces it
; as an outdated daemon (at once when idle, else when the user updates). The
; fixed
; command below reads the file into a script block and runs it with the
; install folder, both handed over in environment variables (paths need no
; quoting there). It is the base64 of this text as UTF-16LE (update.rs's test
; holds the same text and checks the encoding):
;   & ([scriptblock]::Create([IO.File]::ReadAllText($env:CHIMAERA_STOP_SCRIPT))) $env:CHIMAERA_STOP_DIR
!define CHIMAERA_STOP_COMMAND "JgAgACgAWwBzAGMAcgBpAHAAdABiAGwAbwBjAGsAXQA6ADoAQwByAGUAYQB0AGUAKABbAEkATwAuAEYAaQBsAGUAXQA6ADoAUgBlAGEAZABBAGwAbABUAGUAeAB0ACgAJABlAG4AdgA6AEMASABJAE0AQQBFAFIAQQBfAFMAVABPAFAAXwBTAEMAUgBJAFAAVAApACkAKQAgACQAZQBuAHYAOgBDAEgASQBNAEEARQBSAEEAXwBTAFQATwBQAF8ARABJAFIA"
; Sets $1 to the execution policy Windows PowerShell's Group Policy key under
; ROOT sets, "" for none, read as PowerShell reads it (and as
; chimaera_core::win::powershell_policy_refuses does): EnableScripts 0 is
; Restricted, 1 is whatever ExecutionPolicy says, anything else sets nothing.
; ReadRegStr gives a DWORD as its decimal text (with the error flag set,
; which nothing here reads). ExecutionPolicy is compared without surrounding
; spaces, tabs or line breaks, as key_policy trims it. Uses $0.
!macro CHIMAERA_POLICY_OF ROOT
  StrCpy $1 ""
  ReadRegStr $0 ${ROOT} "SOFTWARE\Policies\Microsoft\Windows\PowerShell" "EnableScripts"
  ${If} $0 == "0"
    StrCpy $1 "Restricted"
  ${ElseIf} $0 == "1"
    ReadRegStr $1 ${ROOT} "SOFTWARE\Policies\Microsoft\Windows\PowerShell" "ExecutionPolicy"
    ${Do}
      StrCpy $0 $1 1
      ${If} $0 != " "
      ${AndIf} $0 != "$\t"
      ${AndIf} $0 != "$\r"
      ${AndIf} $0 != "$\n"
        ${ExitDo}
      ${EndIf}
      StrCpy $1 $1 "" 1
    ${Loop}
    ${Do}
      StrCpy $0 $1 1 -1
      ${If} $0 != " "
      ${AndIf} $0 != "$\t"
      ${AndIf} $0 != "$\r"
      ${AndIf} $0 != "$\n"
        ${ExitDo}
      ${EndIf}
      StrCpy $1 $1 -1
    ${Loop}
  ${EndIf}
  ClearErrors
!macroend
!macro CHIMAERA_DAEMON_FUNCTIONS UN
; Pushes 1 when a Group Policy allows Windows PowerShell only signed scripts
; (AllSigned) or none (Restricted): the machine's policy first, then the
; user's, in the 64-bit view where Windows keeps them. LogicLib's == ignores
; case, as PowerShell does.
Function ${UN}ChimaeraPolicyRefuses
  Push $0
  Push $1
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
  !insertmacro CHIMAERA_POLICY_OF HKLM
  ${If} $1 == ""
    !insertmacro CHIMAERA_POLICY_OF HKCU
  ${EndIf}
  ${If} ${RunningX64}
    SetRegView lastused
  ${EndIf}
  StrCpy $0 0
  ${If} $1 == "AllSigned"
  ${OrIf} $1 == "Restricted"
    StrCpy $0 1
  ${EndIf}
  Pop $1
  Exch $0
FunctionEnd

Function ${UN}ChimaeraDaemonScript
  InitPluginsDir
  FileOpen $0 "$PLUGINSDIR\chimaera-daemon.ps1" w
  FileWrite $0 `$$ErrorActionPreference = 'SilentlyContinue'$\r$\n`
  FileWrite $0 `$$dir = $$args[0] + '\'$\r$\n`
  FileWrite $0 `$$files = @("$$env:USERPROFILE\.chimaera\manifest.json", "$$env:USERPROFILE\.chimaera-dev\data\manifest.json")$\r$\n`
  FileWrite $0 `if ($$env:CHIMAERA_HOME) { $$files += "$$env:CHIMAERA_HOME\data\manifest.json" }$\r$\n`
  FileWrite $0 `foreach ($$f in $$files) {$\r$\n`
  FileWrite $0 `  $$m = Get-Content -Raw -LiteralPath $$f | ConvertFrom-Json$\r$\n`
  FileWrite $0 `  if (-not $$m) { continue }$\r$\n`
  FileWrite $0 `  $$p = Get-Process -Id $$m.pid$\r$\n`
  FileWrite $0 `  if (-not $$p.Path -or -not $$p.Path.StartsWith($$dir, 'OrdinalIgnoreCase')) { continue }$\r$\n`
  FileWrite $0 `  try { Invoke-WebRequest -UseBasicParsing -Method Post -TimeoutSec 5 -Headers @{ Authorization = 'Bearer ' + $$m.token } -Uri ('http://127.0.0.1:' + $$m.port + '/api/v1/stop') | Out-Null } catch {}$\r$\n`
  FileWrite $0 `  if (-not $$p.WaitForExit(10000)) { Stop-Process -Id $$p.Id -Force; [void]$$p.WaitForExit(5000) }$\r$\n`
  FileWrite $0 `}$\r$\n`
  FileClose $0
FunctionEnd

; Sets $ChimaeraDaemon to 1 when the manifest at the path on the stack names a
; live process whose image is in this install's folder (the exe, or the exe
; renamed under it). Manifests are pretty JSON, one field per line:
; `"pid": 1234,`.
Function ${UN}ChimaeraManifestHere
  Exch $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  StrLen $5 "$INSTDIR\"
  ClearErrors
  FileOpen $1 $0 r
  ${IfNot} ${Errors}
    ${Do}
      ClearErrors
      FileRead $1 $2
      ${If} ${Errors}
        ${ExitDo}
      ${EndIf}
      StrCpy $3 0
      ${Do}
        StrCpy $4 $2 6 $3
        ${If} $4 == '"pid":'
        ${OrIf} $4 == ""
          ${ExitDo}
        ${EndIf}
        IntOp $3 $3 + 1
      ${Loop}
      ${If} $4 == '"pid":'
        IntOp $3 $3 + 6
        StrCpy $2 $2 "" $3
        ${Do}
          StrCpy $4 $2 1
          ${If} $4 != " "
            ${ExitDo}
          ${EndIf}
          StrCpy $2 $2 "" 1
        ${Loop}
        IntOp $3 $2 + 0
        ${If} $3 > 0
          ; PROCESS_QUERY_LIMITED_INFORMATION
          System::Call "kernel32::OpenProcess(i 0x1000, i 0, i r3) p .r4"
          ${If} $4 <> 0
            System::Call "kernel32::QueryFullProcessImageNameW(p r4, i 0, w .r2, *i ${NSIS_MAX_STRLEN})"
            System::Call "kernel32::CloseHandle(p r4)"
            StrCpy $2 $2 $5
            ${IfThen} $2 == "$INSTDIR\" ${|} StrCpy $ChimaeraDaemon 1 ${|}
          ${EndIf}
        ${EndIf}
        ${ExitDo}
      ${EndIf}
    ${Loop}
    FileClose $1
  ${EndIf}
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; The native PowerShell: this installer is a 32-bit process, and a 32-bit
; PowerShell cannot read a 64-bit process's path. The two variables are
; cleared again so nothing this installer starts later inherits them.
Function ${UN}ChimaeraDaemonRun
  Push $0
  Push $1
  StrCpy $1 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  ${If} ${FileExists} "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
    StrCpy $1 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  ${EndIf}
  System::Call 'kernel32::SetEnvironmentVariableW(w "CHIMAERA_STOP_SCRIPT", w "$PLUGINSDIR\chimaera-daemon.ps1")'
  System::Call 'kernel32::SetEnvironmentVariableW(w "CHIMAERA_STOP_DIR", w "$INSTDIR")'
  nsExec::Exec '"$1" -NoProfile -NonInteractive -EncodedCommand ${CHIMAERA_STOP_COMMAND}'
  Pop $0
  System::Call 'kernel32::SetEnvironmentVariableW(w "CHIMAERA_STOP_SCRIPT", p 0)'
  System::Call 'kernel32::SetEnvironmentVariableW(w "CHIMAERA_STOP_DIR", p 0)'
  Pop $1
  Pop $0
FunctionEnd

; Pushes 1 when chimaera runs from $INSTDIR: any process Restart Manager sees
; using the exe (a window, the daemon), or a daemon a manifest names (which
; Restart Manager misses when the exe file was replaced under it).
Function ${UN}ChimaeraRunning
  StrCpy $R4 0
  StrCpy $ChimaeraDaemon 0
  !insertmacro RestartManager_StartSession $R0
  ${If} $R0 != ""
    !insertmacro RestartManager_RegisterFile $R0 "$INSTDIR\${MAINBINARYNAME}.exe"
    ${If} $0 = 0
      System::Call 'RSTRTMGR::RmGetList(p R0, *i .r1, *i .r2, p 0, *i .r3) i .r0'
      ${IfThen} $0 = ${ERROR_MORE_DATA} ${|} StrCpy $R4 1 ${|}
    ${EndIf}
    !insertmacro RestartManager_EndSession $R0
  ${EndIf}
  Push "$PROFILE\.chimaera\manifest.json"
  Call ${UN}ChimaeraManifestHere
  Push "$PROFILE\.chimaera-dev\data\manifest.json"
  Call ${UN}ChimaeraManifestHere
  ReadEnvStr $0 CHIMAERA_HOME
  ${If} $0 != ""
    Push "$0\data\manifest.json"
    Call ${UN}ChimaeraManifestHere
  ${EndIf}
  ${IfThen} $ChimaeraDaemon = 1 ${|} StrCpy $R4 1 ${|}
  Push $R4
FunctionEnd

; Asks a daemon ChimaeraRunning found to stop; no PowerShell when there is none,
; nor when a Group Policy refuses unsigned scripts (then the close keyed on the
; exe ends it, unless it runs from an image renamed aside; see above).
Function ${UN}ChimaeraStopDaemon
  ${If} $ChimaeraDaemon = 1
    Push $0
    Call ${UN}ChimaeraPolicyRefuses
    Pop $0
    ${If} $0 = 0
      Call ${UN}ChimaeraDaemonScript
      Call ${UN}ChimaeraDaemonRun
    ${EndIf}
    Pop $0
  ${EndIf}
FunctionEnd
!macroend
!insertmacro CHIMAERA_DAEMON_FUNCTIONS ""
!insertmacro CHIMAERA_DAEMON_FUNCTIONS "un."

; Uninstaller Pages
; 1. Confirm uninstall page
; chimaera: one compact question with the app-data choice and Uninstall /
; Cancel (window.nsh draws it), in place of MUI's confirm page and its added
; check box.
Var DeleteAppDataCheckboxState
UninstPage custom un.PageConfirm un.PageConfirmLeave
Function un.PageConfirm
  Call un.SkipIfPassive
  Call un.ChimaeraConfirmPage
FunctionEnd
Function un.PageConfirmLeave
  ${NSD_GetState} $ChimaeraDataCheckbox $DeleteAppDataCheckboxState
FunctionEnd

; 2. Uninstalling Page
; chimaera: the same compact progress view as the installer's.
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ChimaeraProgressShow
!insertmacro MUI_UNPAGE_INSTFILES

;Languages
{{#each languages}}
!insertmacro MUI_LANGUAGE "{{this}}"
{{/each}}
!insertmacro MUI_RESERVEFILE_LANGDLL
{{#each language_files}}
  !include "{{this}}"
{{/each}}

Function .onInit
  ${GetOptions} $CMDLINE "/P" $PassiveMode
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ${GetOptions} $CMDLINE "/NS" $NoShortcutMode
  ${IfNot} ${Errors}
    StrCpy $NoShortcutMode 1
  ${EndIf}

  ${GetOptions} $CMDLINE "/UPDATE" $UpdateMode
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}

  ; chimaera: a run with neither /P nor /S is a double-click. It takes the
  ; passive path, so it shows no pages and closes itself, and Section Install
  ; then opens the app (ChimaeraOpenApp).
  ${IfNot} ${Silent}
  ${AndIf} $PassiveMode <> 1
    StrCpy $OneClick 1
    StrCpy $PassiveMode 1
  ${EndIf}
  ${If} $UpdateMode = 1
    StrCpy $ChimaeraStatus "$(chimaeraUpdating)"
  ${Else}
    StrCpy $ChimaeraStatus "$(chimaeraInstalling)"
  ${EndIf}

  !if "${DISPLAYLANGUAGESELECTOR}" == "true"
    !insertmacro MUI_LANGDLL_DISPLAY
  !endif

  !insertmacro SetContext

  ; chimaera: is chimaera already installed?
  ReadRegStr $0 SHCTX "${UNINSTKEY}" "UninstallString"
  ${IfThen} $0 != "" ${|} StrCpy $Reinstall 1 ${|}

  ${If} $INSTDIR == "${PLACEHOLDER_INSTALL_DIR}"
    ; Set default install location
    !if "${INSTALLMODE}" == "perMachine"
      ${If} ${RunningX64}
        !if "${ARCH}" == "x64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else if "${ARCH}" == "arm64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else
          StrCpy $INSTDIR "$PROGRAMFILES\${PRODUCTNAME}"
        !endif
      ${Else}
        StrCpy $INSTDIR "$PROGRAMFILES\${PRODUCTNAME}"
      ${EndIf}
    !else if "${INSTALLMODE}" == "currentUser"
      StrCpy $INSTDIR "$LOCALAPPDATA\${PRODUCTNAME}"
    !endif

    Call RestorePreviousInstallLocation
  ${EndIf}


  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_INIT
  !endif

  ; Abort downgrades if they are disabled, in the modes that skip the reinstall page choice:
  ; silent, passive and update
  !if "${ALLOWDOWNGRADES}" == "false"
  ${If} ${Silent}
  ${OrIf} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    ReadRegStr $R0 SHCTX "${UNINSTKEY}" "DisplayVersion"
    nsis_tauri_utils::SemverCompare "${VERSION}" $R0
    Pop $R0
    ; If downgrading
    ${If} $R0 = -1
      ${If} ${Silent}
        System::Call 'kernel32::AttachConsole(i -1)i.r0'
        ${If} $0 <> 0
          System::Call 'kernel32::GetStdHandle(i -11)i.r0'
          System::call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)' ; set red color
          FileWrite $0 "$(silentDowngrades)"
        ${EndIf}
      ${Else}
        MessageBox MB_ICONSTOP "$(silentDowngrades)"
      ${EndIf}
      Abort
    ${EndIf}
  ${EndIf}
  !endif
FunctionEnd

Section WebView2
  ; Check if Webview2 is already installed and skip this section
  ${If} ${RunningX64}
    ReadRegStr $4 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\${WEBVIEW2APPGUID}" "pv"
  ${Else}
    ReadRegStr $4 HKLM "SOFTWARE\Microsoft\EdgeUpdate\Clients\${WEBVIEW2APPGUID}" "pv"
  ${EndIf}
  ${If} $4 == ""
    ReadRegStr $4 HKCU "SOFTWARE\Microsoft\EdgeUpdate\Clients\${WEBVIEW2APPGUID}" "pv"
  ${EndIf}

  ${If} $4 == ""
    ; Webview2 installation
    ;
    ; Skip if updating
    ${If} $UpdateMode <> 1
      !if "${INSTALLWEBVIEW2MODE}" == "downloadBootstrapper"
        Delete "$TEMP\MicrosoftEdgeWebview2Setup.exe"
        DetailPrint "$(webview2Downloading)"
        NSISdl::download "https://go.microsoft.com/fwlink/p/?LinkId=2124703" "$TEMP\MicrosoftEdgeWebview2Setup.exe"
        Pop $0
        ${If} $0 == "success"
          DetailPrint "$(webview2DownloadSuccess)"
        ${Else}
          DetailPrint "$(webview2DownloadError)"
          Abort "$(webview2AbortError)"
        ${EndIf}
        StrCpy $6 "$TEMP\MicrosoftEdgeWebview2Setup.exe"
        Goto install_webview2
      !endif

      !if "${INSTALLWEBVIEW2MODE}" == "embedBootstrapper"
        Delete "$TEMP\MicrosoftEdgeWebview2Setup.exe"
        File "/oname=$TEMP\MicrosoftEdgeWebview2Setup.exe" "${WEBVIEW2BOOTSTRAPPERPATH}"
        DetailPrint "$(installingWebview2)"
        StrCpy $6 "$TEMP\MicrosoftEdgeWebview2Setup.exe"
        Goto install_webview2
      !endif

      !if "${INSTALLWEBVIEW2MODE}" == "offlineInstaller"
        Delete "$TEMP\MicrosoftEdgeWebView2RuntimeInstaller.exe"
        File "/oname=$TEMP\MicrosoftEdgeWebView2RuntimeInstaller.exe" "${WEBVIEW2INSTALLERPATH}"
        DetailPrint "$(installingWebview2)"
        StrCpy $6 "$TEMP\MicrosoftEdgeWebView2RuntimeInstaller.exe"
        Goto install_webview2
      !endif

      Goto webview2_done

      install_webview2:
        DetailPrint "$(installingWebview2)"
        ; $6 holds the path to the webview2 installer
        ExecWait "$6 ${WEBVIEW2INSTALLERARGS} /install" $1
        ${If} $1 = 0
          DetailPrint "$(webview2InstallSuccess)"
        ${Else}
          DetailPrint "$(webview2InstallError)"
          Abort "$(webview2AbortError)"
        ${EndIf}
      webview2_done:
    ${EndIf}
  ${Else}
    !if "${MINIMUMWEBVIEW2VERSION}" != ""
      ${VersionCompare} "${MINIMUMWEBVIEW2VERSION}" "$4" $R0
      ${If} $R0 = 1
        update_webview:
          DetailPrint "$(installingWebview2)"
          ${If} ${RunningX64}
            ReadRegStr $R1 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate" "path"
          ${Else}
            ReadRegStr $R1 HKLM "SOFTWARE\Microsoft\EdgeUpdate" "path"
          ${EndIf}
          ${If} $R1 == ""
            ReadRegStr $R1 HKCU "SOFTWARE\Microsoft\EdgeUpdate" "path"
          ${EndIf}
          ${If} $R1 != ""
            ; Chromium updater docs: https://source.chromium.org/chromium/chromium/src/+/main:docs/updater/user_manual.md
            ; Modified from "HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Microsoft EdgeWebView\ModifyPath"
            ExecWait `"$R1" /install appguid=${WEBVIEW2APPGUID}&needsadmin=true` $1
            ${If} $1 = 0
              DetailPrint "$(webview2InstallSuccess)"
            ${Else}
              MessageBox MB_ICONEXCLAMATION|MB_ABORTRETRYIGNORE "$(webview2InstallError)" IDIGNORE ignore IDRETRY update_webview
              Quit
              ignore:
            ${EndIf}
          ${EndIf}
      ${EndIf}
    !endif
  ${EndIf}
SectionEnd

Section Install
  ; chimaera: the status line shows this script's words, not NSIS's file log.
  SetDetailsPrint none
  SetOutPath $INSTDIR

  !ifmacrodef NSIS_HOOK_PREINSTALL
    !insertmacro NSIS_HOOK_PREINSTALL
  !endif

  ; chimaera: a double-click asks before it closes a running chimaera (a
  ; window, or the daemon); /P and /S runs, the updater's among them, close it
  ; without asking, as upstream. The daemon is asked to stop first, then
  ; upstream's check closes what is left without asking again. A refusal's
  ; reason goes to the status line.
  SetDetailsPrint textonly
  Call ChimaeraRunning
  Pop $R4
  ${If} $R4 = 1
    ${If} $OneClick = 1
      MessageBox MB_OKCANCEL "$(appRunningOkKill)" IDOK chimaera_close_app
      Abort "$(appRunning)"
      chimaera_close_app:
    ${EndIf}
    Call ChimaeraStopDaemon
  ${EndIf}
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  SetDetailsPrint none

  ; chimaera: a daemon pins its build as a hard link to this exe
  ; (.chimaera\builds\<build id>\chimaera.exe), and File writes over an
  ; existing file in place, which would give the pin the new build's bytes
  ; (and fails outright while a pinned image runs). Renamed aside, the old
  ; file keeps its bytes under the pin's name and File makes a new one; a
  ; rename works while either name's image runs. The aside name goes right
  ; after; one still running from this folder's own name refuses its delete,
  ; and the next install or the uninstall removes it. It goes only once the
  ; new exe is written: a write File skips (Ignore, which a /S run takes
  ; unasked) or an install aborted mid-write (.onInstFailed) puts it back, so
  ; the shortcuts, the Run key and the updater never point at a missing exe.
  StrCpy $ChimaeraAside ""
  Delete "$INSTDIR\${MAINBINARYNAME}.exe.old-*"
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    System::Call "kernel32::GetTickCount() i .r0"
    StrCpy $R9 "$INSTDIR\${MAINBINARYNAME}.exe.old-$0"
    ClearErrors
    Rename "$INSTDIR\${MAINBINARYNAME}.exe" $R9
    ${IfThen} ${Errors} ${|} StrCpy $R9 "" ${|}
  ${Else}
    StrCpy $R9 ""
  ${EndIf}
  StrCpy $ChimaeraAside $R9

  ; Copy main executable
  ClearErrors
  File "${MAINBINARYSRCPATH}"
  ${If} ${Errors}
  ${OrIfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    Call ChimaeraRestoreAside
  ${Else}
    StrCpy $ChimaeraAside ""
    ${IfThen} $R9 != "" ${|} Delete $R9 ${|}
  ${EndIf}

  ; Copy resources
  {{#each resources_dirs}}
    CreateDirectory "$INSTDIR\\{{this}}"
  {{/each}}
  {{#each resources}}
    File /a "/oname={{this.[1]}}" "{{no-escape @key}}"
  {{/each}}

  ; Copy external binaries
  {{#each binaries}}
    File /a "/oname={{this}}" "{{no-escape @key}}"
  {{/each}}

  ; Create file associations
  {{#each file_associations as |association| ~}}
    {{#each association.ext as |ext| ~}}
       !insertmacro APP_ASSOCIATE "{{ext}}" "{{or association.name ext}}" "{{association-description association.description ext}}" "$INSTDIR\${MAINBINARYNAME}.exe,0" "Open with ${PRODUCTNAME}" "$INSTDIR\${MAINBINARYNAME}.exe $\"%1$\""
    {{/each}}
  {{/each}}

  ; Register deep links
  {{#each deep_link_protocols as |protocol| ~}}
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "URL Protocol" ""
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "" "URL:${BUNDLEID} protocol"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
  {{/each}}

  ; Create uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Save $INSTDIR in registry for future installations
  WriteRegStr SHCTX "${MANUPRODUCTKEY}" "" $INSTDIR

  !if "${INSTALLMODE}" == "both"
    ; Save install mode to be selected by default for the next installation such as updating
    ; or when uninstalling
    WriteRegStr SHCTX "${UNINSTKEY}" $MultiUser.InstallMode 1
  !endif

  ; Remove old main binary if it doesn't match new main binary name
  ReadRegStr $OldMainBinaryName SHCTX "${UNINSTKEY}" "MainBinaryName"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}

  ; Save current MAINBINARYNAME for future updates
  WriteRegStr SHCTX "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"

  ; Registry information for add/remove programs
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoModify" "1"
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoRepair" "1"

  ; chimaera: GetSize writes its "Size: Files:" line to the status line and
  ; ends with SetDetailsPrint both; the window is held unpainted while it runs,
  ; then gets its own status back.
  LockWindow on
  ${GetSize} "$INSTDIR" "/M=uninstall.exe /S=0K /G=0" $0 $1 $2
  SetDetailsPrint none
  ${IfNot} ${Silent}
    Push $ChimaeraStatus
    Call ChimaeraSetStatus
  ${EndIf}
  LockWindow off
  IntOp $0 $0 + ${ESTIMATEDSIZE}
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD SHCTX "${UNINSTKEY}" "EstimatedSize" "$0"

  !if "${HOMEPAGE}" != ""
    WriteRegStr SHCTX "${UNINSTKEY}" "URLInfoAbout" "${HOMEPAGE}"
    WriteRegStr SHCTX "${UNINSTKEY}" "URLUpdateInfo" "${HOMEPAGE}"
    WriteRegStr SHCTX "${UNINSTKEY}" "HelpLink" "${HOMEPAGE}"
  !endif

  ; Create start menu shortcut
  !insertmacro MUI_STARTMENU_WRITE_BEGIN Application
    Call CreateOrUpdateStartMenuShortcut
  !insertmacro MUI_STARTMENU_WRITE_END

  ; Create desktop shortcut for silent and passive installers
  ; because finish page will be skipped
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ; chimaera: but a double-click over an existing install leaves the desktop
    ; as the person left it.
    ${If} $OneClick <> 1
    ${OrIf} $Reinstall <> 1
      Call CreateOrUpdateDesktopShortcut
    ${EndIf}
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTINSTALL
    !insertmacro NSIS_HOOK_POSTINSTALL
  !endif

  ; chimaera: a double-click ends in the app.
  ${If} $OneClick = 1
    Call ChimaeraOpenApp
  ${EndIf}

  ; Auto close this page for passive mode
  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

; chimaera: the old exe back under its own name when the new one was not
; written. Only File can have made the name since the rename, so what is
; there is the new exe cut short by a failed write (File's Abort leaves it).
Function ChimaeraRestoreAside
  ${If} $ChimaeraAside != ""
    ${If} ${FileExists} "$ChimaeraAside"
      Delete "$INSTDIR\${MAINBINARYNAME}.exe"
      Rename "$ChimaeraAside" "$INSTDIR\${MAINBINARYNAME}.exe"
    ${EndIf}
    StrCpy $ChimaeraAside ""
  ${EndIf}
FunctionEnd

; chimaera: an install that ends on Abort after File failed (a GUI run once
; Cancel is clicked, a /S run at once) must not leave the exe renamed aside.
Function .onInstFailed
  Call ChimaeraRestoreAside
FunctionEnd

Function .onInstSuccess
  ; Check for `/R` flag only in silent and passive installers because
  ; GUI installer has a toggle for the user to (re)start the app
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ${GetOptions} $CMDLINE "/R" $R0
    ${IfNot} ${Errors}
      ${GetOptions} $CMDLINE "/ARGS" $R0
      nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" "$R0"
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.onInit
  !insertmacro SetContext

  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_UNINIT
  !endif

  !insertmacro MUI_UNGETLANGUAGE

  ${GetOptions} $CMDLINE "/P" $PassiveMode
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}

  ${GetOptions} $CMDLINE "/UPDATE" $UpdateMode
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}

  StrCpy $ChimaeraStatus "$(chimaeraRemoving)" ; chimaera
FunctionEnd

Section Uninstall
  ; chimaera: the status line shows this script's words, not NSIS's file log.
  SetDetailsPrint textonly

  !ifmacrodef NSIS_HOOK_PREUNINSTALL
    !insertmacro NSIS_HOOK_PREUNINSTALL
  !endif

  ; chimaera: as in Section Install: ask (unless /P or /S), stop the daemon
  ; gracefully, then upstream's check closes what is left without asking.
  Call un.ChimaeraRunning
  Pop $R4
  ${If} $R4 = 1
    ${IfNot} ${Silent}
    ${AndIf} $PassiveMode <> 1
      MessageBox MB_OKCANCEL "$(chimaeraUninstallRunning)" IDOK chimaera_un_close_app
      Abort "$(chimaeraUninstallStopped)"
      chimaera_un_close_app:
    ${EndIf}
    Call un.ChimaeraStopDaemon
  ${EndIf}
  StrCpy $ChimaeraPassive $PassiveMode
  StrCpy $PassiveMode 1
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  StrCpy $PassiveMode $ChimaeraPassive
  SetDetailsPrint none ; chimaera

  ; Delete the app directory and its content from disk
  ; Copy main executable
  Delete "$INSTDIR\${MAINBINARYNAME}.exe"
  ; chimaera: and an old exe an install set aside but could not remove.
  Delete "$INSTDIR\${MAINBINARYNAME}.exe.old-*"

  ; Delete resources
  {{#each resources}}
    Delete "$INSTDIR\\{{this.[1]}}"
  {{/each}}

  ; Delete external binaries
  {{#each binaries}}
    Delete "$INSTDIR\\{{this}}"
  {{/each}}

  ; Delete app associations
  {{#each file_associations as |association| ~}}
    {{#each association.ext as |ext| ~}}
      !insertmacro APP_UNASSOCIATE "{{ext}}" "{{or association.name ext}}"
    {{/each}}
  {{/each}}

  ; Delete deep links
  {{#each deep_link_protocols as |protocol| ~}}
    ReadRegStr $R7 SHCTX "Software\Classes\\{{protocol}}\shell\open\command" ""
    ${If} $R7 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
      DeleteRegKey SHCTX "Software\Classes\\{{protocol}}"
    ${EndIf}
  {{/each}}


  ; Delete uninstaller
  Delete "$INSTDIR\uninstall.exe"

  {{#each resources_ancestors}}
  RMDir /REBOOTOK "$INSTDIR\\{{this}}"
  {{/each}}
  RMDir "$INSTDIR"

  ; Remove shortcuts if not updating
  ${If} $UpdateMode <> 1
    !insertmacro DeleteAppUserModelId

    ; Remove start menu shortcut
    !insertmacro MUI_STARTMENU_GETFOLDER Application $AppStartMenuFolder
    !insertmacro IsShortcutTarget "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
      RMDir "$SMPROGRAMS\$AppStartMenuFolder"
    ${EndIf}
    !insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    ${EndIf}

    ; Remove desktop shortcuts
    !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
      Delete "$DESKTOP\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}

  ; Remove registry information for add/remove programs
  !if "${INSTALLMODE}" == "both"
    DeleteRegKey SHCTX "${UNINSTKEY}"
  !else if "${INSTALLMODE}" == "perMachine"
    DeleteRegKey HKLM "${UNINSTKEY}"
  !else
    DeleteRegKey HKCU "${UNINSTKEY}"
  !endif

  ; Removes the Autostart entry for ${PRODUCTNAME} from the HKCU Run key if it exists.
  ; This ensures the program does not launch automatically after uninstallation if it exists.
  ; If it doesn't exist, it does nothing.
  ; We do this when not updating (to preserve the registry value on updates)
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  ${EndIf}

  ; chimaera: the daemon's pinned builds (.chimaera\builds\<build id>\, see
  ; chimaera_core::builds_dir) are program files, not the person's data, and
  ; only a running daemon sweeps them, so they go with the program whatever
  ; the app-data choice; the rest of .chimaera (workspaces, hosts, settings)
  ; stays, as the confirm page says. The daemon from this folder is stopped by
  ; now. Another daemon on the same home (a CLI install) puts its own build
  ; back within ten minutes (pin.rs), and a file whose image still runs stays where it is.
  ${If} $UpdateMode <> 1
    RMDir /r "$PROFILE\.chimaera\builds"
  ${EndIf}

  ; Delete app data if the checkbox is selected
  ; and if not updating
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ; Clear the install location $INSTDIR from registry
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"

    ; Clear the install language from registry
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"

    SetShellVarContext current
    RmDir /r "$APPDATA\${BUNDLEID}"
    RmDir /r "$LOCALAPPDATA\${BUNDLEID}"
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTUNINSTALL
    !insertmacro NSIS_HOOK_POSTUNINSTALL
  !endif

  ; Auto close if passive mode or updating
  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    SetAutoClose true
  ${Else}
    ; chimaera: the window has no Close button: say it is done, then close.
    Push "$(chimaeraRemoved)"
    Call un.ChimaeraSetStatus
    Sleep 1200
    SetAutoClose true
  ${EndIf}
SectionEnd

Function RestorePreviousInstallLocation
  ReadRegStr $4 SHCTX "${MANUPRODUCTKEY}" ""
  StrCmp $4 "" +2 0
    StrCpy $INSTDIR $4
FunctionEnd

Function Skip
  Abort
FunctionEnd

Function SkipIfPassive
  ${IfThen} $PassiveMode = 1  ${|} Abort ${|}
FunctionEnd
Function un.SkipIfPassive
  ${IfThen} $PassiveMode = 1  ${|} Abort ${|}
FunctionEnd

Function CreateOrUpdateStartMenuShortcut
  ; We used to use product name as MAINBINARYNAME
  ; migrate old shortcuts to target the new MAINBINARYNAME
  StrCpy $R0 0

  !insertmacro IsShortcutTarget "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$INSTDIR\$OldMainBinaryName"
  Pop $0
  ${If} $0 = 1
    !insertmacro SetShortcutTarget "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    StrCpy $R0 1
  ${EndIf}

  !insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\$OldMainBinaryName"
  Pop $0
  ${If} $0 = 1
    !insertmacro SetShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    StrCpy $R0 1
  ${EndIf}

  ${If} $R0 = 1
    Return
  ${EndIf}

  ; Skip creating shortcut if in update mode or no shortcut mode
  ; but always create if migrating from wix
  ${If} $WixMode = 0
    ${If} $UpdateMode = 1
    ${OrIf} $NoShortcutMode = 1
      Return
    ${EndIf}
  ${EndIf}

  !if "${STARTMENUFOLDER}" != ""
    CreateDirectory "$SMPROGRAMS\$AppStartMenuFolder"
    CreateShortcut "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
  !else
    CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  !endif
FunctionEnd

Function CreateOrUpdateDesktopShortcut
  ; We used to use product name as MAINBINARYNAME
  ; migrate old shortcuts to target the new MAINBINARYNAME
  !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\$OldMainBinaryName"
  Pop $0
  ${If} $0 = 1
    !insertmacro SetShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Return
  ${EndIf}

  ; Skip creating shortcut if in update mode or no shortcut mode
  ; but always create if migrating from wix
  ${If} $WixMode = 0
    ${If} $UpdateMode = 1
    ${OrIf} $NoShortcutMode = 1
      Return
    ${EndIf}
  ${EndIf}

  CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
FunctionEnd
