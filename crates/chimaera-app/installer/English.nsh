; chimaera's installer and uninstaller words (bundle > windows > nsis >
; customLanguageFiles > English), in place of Tauri's English file.
;
; It carries every string Tauri's English.nsh defines (tauri-bundler 2.10.3),
; since installer.nsi and Tauri's utils.nsh name them, reworded where chimaera
; shows them, then chimaera's own. Strings only the skipped wizard pages show
; keep Tauri's words.
;
; UTF-8 without a BOM: the bundler copies this file next to installer.nsi and
; puts a BOM in front itself, which is what lets NSIS read the typography below
; (a BOM of our own would become a second one, and makensis rejects it).

; Tauri's (utils.nsh's running-app check shows these three).
LangString appRunning ${LANG_ENGLISH} "Setup stopped: ${PRODUCTNAME} is still running. Run Setup again to close it and install."
LangString appRunningOkKill ${LANG_ENGLISH} "${PRODUCTNAME} is running, in a window or in the background for your sessions.$\n$\nSetup will close it to continue. Conversations resume and terminals restart when ${PRODUCTNAME} opens again."
LangString failedToKillApp ${LANG_ENGLISH} "Setup couldn’t close ${PRODUCTNAME}. Restart Windows, then run Setup again."
LangString addOrReinstall ${LANG_ENGLISH} "Add/Reinstall components"
LangString alreadyInstalled ${LANG_ENGLISH} "Already Installed"
LangString alreadyInstalledLong ${LANG_ENGLISH} "${PRODUCTNAME} ${VERSION} is already installed. Select the operation you want to perform and click Next to continue."
LangString chooseMaintenanceOption ${LANG_ENGLISH} "Choose the maintenance option to perform."
LangString choowHowToInstall ${LANG_ENGLISH} "Choose how you want to install ${PRODUCTNAME}."
LangString createDesktop ${LANG_ENGLISH} "Create desktop shortcut"
LangString dontUninstall ${LANG_ENGLISH} "Do not uninstall"
LangString dontUninstallDowngrade ${LANG_ENGLISH} "Do not uninstall (Downgrading without uninstall is disabled for this installer)"
LangString installingWebview2 ${LANG_ENGLISH} "Installing Microsoft WebView2…"
LangString newerVersionInstalled ${LANG_ENGLISH} "A newer version of ${PRODUCTNAME} is already installed! It is not recommended that you install an older version. If you really want to install this older version, it's better to uninstall the current version first. Select the operation you want to perform and click Next to continue."
LangString older ${LANG_ENGLISH} "older"
LangString olderOrUnknownVersionInstalled ${LANG_ENGLISH} "An $R4 version of ${PRODUCTNAME} is installed on your system. It's recommended that you uninstall the current version before installing. Select the operation you want to perform and click Next to continue."
LangString silentDowngrades ${LANG_ENGLISH} "Downgrades are disabled for this installer, can't proceed with the silent installer, please use the graphical interface installer instead.$\n"
LangString unableToUninstall ${LANG_ENGLISH} "Setup couldn’t remove the earlier ${PRODUCTNAME}."
LangString uninstallApp ${LANG_ENGLISH} "Uninstall ${PRODUCTNAME}"
LangString uninstallBeforeInstalling ${LANG_ENGLISH} "Uninstall before installing"
LangString unknown ${LANG_ENGLISH} "unknown"
LangString webview2AbortError ${LANG_ENGLISH} "Microsoft WebView2 didn’t install, and ${PRODUCTNAME} needs it. Check the connection and run Setup again."
LangString webview2DownloadError ${LANG_ENGLISH} "Downloading Microsoft WebView2 failed: $0"
LangString webview2DownloadSuccess ${LANG_ENGLISH} "Microsoft WebView2 downloaded"
LangString webview2Downloading ${LANG_ENGLISH} "Downloading Microsoft WebView2…"
LangString webview2InstallError ${LANG_ENGLISH} "Installing Microsoft WebView2 failed (exit code $1)"
LangString webview2InstallSuccess ${LANG_ENGLISH} "Microsoft WebView2 installed"
LangString deleteAppData ${LANG_ENGLISH} "Delete the application data"

; chimaera's own (installer.nsi, window.nsh).
LangString chimaeraInstalling ${LANG_ENGLISH} "Installing…"
LangString chimaeraUpdating ${LANG_ENGLISH} "Updating…"
LangString chimaeraOpening ${LANG_ENGLISH} "Opening ${PRODUCTNAME}…"
LangString chimaeraRemoving ${LANG_ENGLISH} "Removing…"
LangString chimaeraRemoved ${LANG_ENGLISH} "${PRODUCTNAME} is removed from this PC."
LangString chimaeraUninstallAsk ${LANG_ENGLISH} "Remove ${PRODUCTNAME} from this PC?"
LangString chimaeraUninstallRunning ${LANG_ENGLISH} "${PRODUCTNAME} is running, in a window or in the background for your sessions.$\n$\nUninstall will close it to continue."
LangString chimaeraUninstallStopped ${LANG_ENGLISH} "Uninstall stopped: ${PRODUCTNAME} is still running."
LangString chimaeraUninstall ${LANG_ENGLISH} "Uninstall"
LangString chimaeraDeleteData ${LANG_ENGLISH} "Also delete its web view data"
LangString chimaeraDeleteDataNote ${LANG_ENGLISH} "Caches and page storage. Workspaces, hosts and settings in .chimaera stay."
