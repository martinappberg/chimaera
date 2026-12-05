; Chimaera's words on the Windows installer's welcome and finish pages, and
; where its header bitmap sits.
;
; Tauri includes this file (bundle > windows > nsis > installerHooks) near the
; top of its installer.nsi, ahead of the page macros, so these MUI2 defines
; reach those pages without forking the template. It defines no NSIS_HOOK_*
; macro: the install itself stays Tauri's. Keep it ASCII: without a BOM, NSIS
; reads the file in the build machine's ANSI code page.
;
; Never define MUI_FINISHPAGE_SHOWREADME_* or MUI_FINISHPAGE_RUN_FUNCTION here;
; the template defines them (the desktop shortcut and launch checkboxes), and a
; second !define fails the build.

; The header bitmap (icons/windows/installer-header.bmp, the mark and the
; wordmark) is drawn for the header's right end; on the left, MUI2's default,
; the wordmark would run straight into each page's title.
!define MUI_HEADERIMAGE_RIGHT

!define MUI_WELCOMEPAGE_TITLE "Welcome to chimaera"
!define MUI_WELCOMEPAGE_TEXT "A workspace for everything you do with agents: conversations, terminals, files and git review, on this PC, over SSH or on a cluster.$\r$\n$\r$\nchimaera installs for your account only, so it needs no administrator rights.$\r$\n$\r$\nClick Next to continue."

!define MUI_FINISHPAGE_TITLE "chimaera is installed"
!define MUI_FINISHPAGE_TEXT "Find it in the Start menu any time.$\r$\n$\r$\nClick Finish to close Setup."
!define MUI_FINISHPAGE_RUN_TEXT "Open chimaera"
