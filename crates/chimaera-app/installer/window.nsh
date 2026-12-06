; The installer's and uninstaller's window: one compact view with the mark,
; the product name, a status line and a thin progress bar, in place of MUI2's
; wizard frame.
;
; Tauri includes this file (bundle > windows > nsis > installerHooks) near the
; top of installer.nsi, after MUI2 and before the template's own defines and
; variables, so nothing here may name ${PRODUCTNAME}, $PassiveMode or any other
; template symbol: the name comes from $(^Name), the words from English.nsh
; (customLanguageFiles), and installer.nsi calls in. It defines no
; NSIS_HOOK_* macro.
;
; The window is MUI2's own, restyled at run time: every frame control is hidden,
; the page area fills a smaller client, and each page lays out its controls in
; pixels scaled by the window's DPI. The frame's buttons stay alive while
; hidden, so Enter is still Next and Esc still Cancel, and the title bar keeps
; its close box, which NSIS enables again if an install fails (the status line
; then says why).
;
; Keep it ASCII: the bundler includes this file where it lies, without a BOM, so
; NSIS reads it in the build machine's ANSI code page. Text with typography
; lives in English.nsh, which the bundler copies and gives a BOM.

; Client size, in pixels at 96 DPI.
!define CHIMAERA_W 420
!define CHIMAERA_H 164
!define CHIMAERA_CONFIRM_H 220

!define /ifndef SWP_NOZORDER 0x0004
!define /ifndef SWP_NOACTIVATE 0x0010
!define /ifndef SWP_FRAMECHANGED 0x0020
!define /ifndef STM_SETICON 0x0170
!define /ifndef PBM_SETBARCOLOR 0x0409
!define /ifndef PBM_SETBKCOLOR 0x2001
!define /ifndef DWMWA_USE_IMMERSIVE_DARK_MODE 20

Var ChimaeraDpi
Var ChimaeraDark
Var ChimaeraBar     ; COLORREF (0x00BBGGRR), for the progress bar
Var ChimaeraTrack
Var ChimaeraTitleFont
Var ChimaeraTextFont
Var ChimaeraNoteFont
Var ChimaeraStatus  ; the progress page's first line; installer.nsi sets it

; The app's light and dark grounds and inks. SetCtlColors takes its colours
; at compile time, so each theme is its own call.
!define CHIMAERA_LIGHT_BG 0xffffff
!define CHIMAERA_LIGHT_INK 0x1d1d20
!define CHIMAERA_LIGHT_MUTED 0x66666e
!define CHIMAERA_DARK_BG 0x1f1f24
!define CHIMAERA_DARK_INK 0xf2f2f5
!define CHIMAERA_DARK_MUTED 0xa2a2aa

!macro CHIMAERA_INK hwnd
  ${If} $ChimaeraDark = 1
    SetCtlColors ${hwnd} ${CHIMAERA_DARK_INK} ${CHIMAERA_DARK_BG}
  ${Else}
    SetCtlColors ${hwnd} ${CHIMAERA_LIGHT_INK} ${CHIMAERA_LIGHT_BG}
  ${EndIf}
!macroend

!macro CHIMAERA_MUTED hwnd
  ${If} $ChimaeraDark = 1
    SetCtlColors ${hwnd} ${CHIMAERA_DARK_MUTED} ${CHIMAERA_DARK_BG}
  ${Else}
    SetCtlColors ${hwnd} ${CHIMAERA_LIGHT_MUTED} ${CHIMAERA_LIGHT_BG}
  ${EndIf}
!macroend

; ${CHIMAERA_PX} out px: px at 96 DPI, in this window's pixels.
!macro CHIMAERA_PX out px
  IntOp ${out} ${px} * $ChimaeraDpi
  IntOp ${out} ${out} / 96
!macroend
!define CHIMAERA_PX "!insertmacro CHIMAERA_PX"

; Moves and sizes a child window, in 96-DPI pixels.
!macro CHIMAERA_PLACE hwnd x y w h
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  ${CHIMAERA_PX} $R0 ${x}
  ${CHIMAERA_PX} $R1 ${y}
  ${CHIMAERA_PX} $R2 ${w}
  ${CHIMAERA_PX} $R3 ${h}
  System::Call "user32::SetWindowPos(p ${hwnd}, p 0, i R0, i R1, i R2, i R3, i ${SWP_NOZORDER}|${SWP_NOACTIVATE})"
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
!macroend
!define CHIMAERA_PLACE "!insertmacro CHIMAERA_PLACE"

; Creates a static control in 96-DPI pixels; its handle goes to `out` (never
; $R0-$R3).
!macro CHIMAERA_STATIC out parent style text x y w h
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  ${CHIMAERA_PX} $R0 ${x}
  ${CHIMAERA_PX} $R1 ${y}
  ${CHIMAERA_PX} $R2 ${w}
  ${CHIMAERA_PX} $R3 ${h}
  ; WS_CHILD | WS_VISIBLE
  System::Call 'user32::CreateWindowExW(i 0, w "STATIC", w "${text}", i 0x50000000|${style}, i R0, i R1, i R2, i R3, p ${parent}, p 0, p 0, p 0) p .s'
  Pop ${out}
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
!macroend

; Sizes the outer window to a client of 96-DPI w x h, keeping its centre, and
; stretches the page area (control 1018) over the whole client.
!macro CHIMAERA_RESIZE w h
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  Push $7
  Push $8
  Push $9
  System::Call "*(i, i, i, i) p.r9"
  System::Call "user32::GetWindowRect(p $HWNDPARENT, p r9)"
  System::Call "*$9(i .r1, i .r2, i .r3, i .r4)"
  System::Call "user32::GetClientRect(p $HWNDPARENT, p r9)"
  System::Call "*$9(i, i, i .r5, i .r6)"
  System::Free $9
  ; The frame's size is the window's less its client's.
  IntOp $7 $3 - $1
  IntOp $7 $7 - $5
  IntOp $8 $4 - $2
  IntOp $8 $8 - $6
  ${CHIMAERA_PX} $5 ${w}
  ${CHIMAERA_PX} $6 ${h}
  IntOp $7 $7 + $5
  IntOp $8 $8 + $6
  ; Same centre: x = (l + r) / 2 - width / 2.
  IntOp $1 $1 + $3
  IntOp $1 $1 / 2
  IntOp $3 $7 / 2
  IntOp $1 $1 - $3
  IntOp $2 $2 + $4
  IntOp $2 $2 / 2
  IntOp $4 $8 / 2
  IntOp $2 $2 - $4
  System::Call "user32::SetWindowPos(p $HWNDPARENT, p 0, i r1, i r2, i r7, i r8, i ${SWP_NOZORDER}|${SWP_NOACTIVATE})"
  GetDlgItem $0 $HWNDPARENT 1018
  System::Call "user32::SetWindowPos(p r0, p 0, i 0, i 0, i r5, i r6, i ${SWP_NOZORDER}|${SWP_NOACTIVATE})"
  ; A page already showing follows the page area.
  FindWindow $0 "#32770" "" $HWNDPARENT
  ${If} $0 <> 0
    System::Call "user32::SetWindowPos(p r0, p 0, i 0, i 0, i r5, i r6, i ${SWP_NOZORDER}|${SWP_NOACTIVATE})"
  ${EndIf}
  Pop $9
  Pop $8
  Pop $7
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
!macroend

; Both the installer and the uninstaller need every function, so each is
; emitted twice: once plain, once with NSIS's "un." prefix.
!macro CHIMAERA_WINDOW_FUNCTIONS UN

; MUI2's .onGUIInit / un.onGUIInit (MUI_CUSTOMFUNCTION_[UN]GUIINIT): before the
; window first shows.
Function ${UN}ChimaeraWindowInit
  System::Call "user32::GetDpiForWindow(p $HWNDPARENT) i .r0"
  ${If} $0 < 96
    StrCpy $0 96
  ${EndIf}
  StrCpy $ChimaeraDpi $0

  ; Follow the app theme Windows is set to, as the app itself does.
  StrCpy $ChimaeraDark 0
  ClearErrors
  ReadRegDWORD $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "AppsUseLightTheme"
  ${IfNot} ${Errors}
  ${AndIf} $0 = 0
    StrCpy $ChimaeraDark 1
  ${EndIf}
  ; The app's light and dark grounds and inks; the bar is the brand's
  ; charcoal (light) or silver (dark) on a quiet track.
  ${If} $ChimaeraDark = 1
    StrCpy $ChimaeraBar 0x00dad4d4
    StrCpy $ChimaeraTrack 0x00423c3a
    System::Call "dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i ${DWMWA_USE_IMMERSIVE_DARK_MODE}, *i 1, i 4)"
  ${Else}
    StrCpy $ChimaeraBar 0x00302c2c
    StrCpy $ChimaeraTrack 0x00ece8e8
  ${EndIf}
  !insertmacro CHIMAERA_INK $HWNDPARENT

  ; Windows 11's Segoe UI Variable when present (the app's own UI font),
  ; else Segoe UI.
  StrCpy $1 "Segoe UI"
  StrCpy $2 "Segoe UI"
  ReadRegStr $0 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts" "Segoe UI Variable (TrueType)"
  ${If} $0 != ""
    StrCpy $1 "Segoe UI Variable Display"
    StrCpy $2 "Segoe UI Variable Text"
  ${EndIf}
  CreateFont $ChimaeraTitleFont $1 17 600
  CreateFont $ChimaeraTextFont $2 10 400
  CreateFont $ChimaeraNoteFont $2 9 400

  ; Hide the whole wizard frame; the page area alone stays.
  StrCpy $0 0
  ${Do}
    FindWindow $0 "" "" $HWNDPARENT $0
    ${If} $0 = 0
      ${ExitDo}
    ${EndIf}
    System::Call "user32::GetDlgCtrlID(p r0) i .r1"
    ${If} $1 <> 1018
      ShowWindow $0 ${SW_HIDE}
    ${EndIf}
  ${Loop}
  !insertmacro CHIMAERA_RESIZE ${CHIMAERA_W} ${CHIMAERA_H}
FunctionEnd

; The mark and the name, top left, on page `parent`.
Function ${UN}ChimaeraHero
  Exch $0
  Push $1
  Push $2
  Push $3
  ${CHIMAERA_PX} $1 48
  System::Call "kernel32::GetModuleHandleW(p 0) p .r2"
  ; 103: the exe's own icon (MUI_ICON / MUI_UNICON), loaded at the size drawn.
  System::Call "user32::LoadImageW(p r2, i 103, i 1, i r1, i r1, i 0) p .r2"
  ; SS_ICON | SS_REALSIZECONTROL
  !insertmacro CHIMAERA_STATIC $3 $0 0x43 "" 36 40 48 48
  SendMessage $3 ${STM_SETICON} $2 0
  !insertmacro CHIMAERA_INK $3
  ; SS_NOPREFIX
  !insertmacro CHIMAERA_STATIC $3 $0 0x80 "$(^Name)" 99 38 290 34
  SendMessage $3 ${WM_SETFONT} $ChimaeraTitleFont 1
  !insertmacro CHIMAERA_INK $3
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; MUI_PAGE_CUSTOMFUNCTION_SHOW of the install / uninstall progress page.
Function ${UN}ChimaeraProgressShow
  !insertmacro CHIMAERA_RESIZE ${CHIMAERA_W} ${CHIMAERA_H}
  FindWindow $0 "#32770" "" $HWNDPARENT
  !insertmacro CHIMAERA_INK $0
  ; The details button and log stay hidden: the status line says what matters.
  GetDlgItem $1 $0 1027
  ShowWindow $1 ${SW_HIDE}
  GetDlgItem $1 $0 1016
  ShowWindow $1 ${SW_HIDE}

  Push $0
  Call ${UN}ChimaeraHero

  GetDlgItem $1 $0 1006
  SendMessage $1 ${WM_SETFONT} $ChimaeraTextFont 1
  !insertmacro CHIMAERA_MUTED $1
  ; Two lines that wrap at words, so a refusal's reason reads in full.
  System::Call "user32::GetWindowLongW(p r1, i -16) i .r2"
  IntOp $2 $2 & 0xFFFFFFE0 ; SS_LEFT
  System::Call "user32::SetWindowLongW(p r1, i -16, i r2)"
  ${CHIMAERA_PLACE} $1 101 74 283 40
  SendMessage $1 ${WM_SETTEXT} 0 "STR:$ChimaeraStatus"

  ; A flat bar in the brand's colours: unthemed, no edge, 4 px.
  GetDlgItem $1 $0 1004
  System::Call 'uxtheme::SetWindowTheme(p r1, w "", w "")'
  System::Call "user32::GetWindowLongW(p r1, i -16) i .r2"
  IntOp $2 $2 & 0xFF7FFFFF ; ~WS_BORDER
  System::Call "user32::SetWindowLongW(p r1, i -16, i r2)"
  System::Call "user32::GetWindowLongW(p r1, i -20) i .r2"
  IntOp $2 $2 & 0xFFFDFDFF ; ~(WS_EX_CLIENTEDGE | WS_EX_STATICEDGE)
  System::Call "user32::SetWindowLongW(p r1, i -20, i r2)"
  SendMessage $1 ${PBM_SETBARCOLOR} 0 $ChimaeraBar
  SendMessage $1 ${PBM_SETBKCOLOR} 0 $ChimaeraTrack
  ${CHIMAERA_PLACE} $1 36 124 348 4
  System::Call "user32::SetWindowPos(p r1, p 0, i 0, i 0, i 0, i 0, i 0x37)" ; FRAMECHANGED|NOMOVE|NOSIZE|NOZORDER|NOACTIVATE
FunctionEnd

; Sets the progress page's status line from a section (the install thread).
Function ${UN}ChimaeraSetStatus
  Exch $0
  Push $1
  FindWindow $1 "#32770" "" $HWNDPARENT
  GetDlgItem $1 $1 1006
  SendMessage $1 ${WM_SETTEXT} 0 "STR:$0"
  Pop $1
  Pop $0
FunctionEnd

!macroend

!insertmacro CHIMAERA_WINDOW_FUNCTIONS ""
!insertmacro CHIMAERA_WINDOW_FUNCTIONS "un."

; --- the uninstaller's one question ------------------------------------------

Var ChimaeraDataCheckbox ; installer.nsi reads its state on leave

; Creates an nsDialogs control in 96-DPI pixels; its handle goes to `out`
; (never $R0-$R3).
!macro CHIMAERA_NSD out kind x y w h text
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  ${CHIMAERA_PX} $R0 ${x}
  ${CHIMAERA_PX} $R1 ${y}
  ${CHIMAERA_PX} $R2 ${w}
  ${CHIMAERA_PX} $R3 ${h}
  ${NSD_Create${kind}} $R0 $R1 $R2 $R3 "${text}"
  Pop ${out}
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
!macroend

; The custom page's create function: the mark and name, the question, the
; app-data choice, and Uninstall / Cancel of its own (the frame's are hidden).
Function un.ChimaeraConfirmPage
  !insertmacro CHIMAERA_RESIZE ${CHIMAERA_W} ${CHIMAERA_CONFIRM_H}
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  !insertmacro CHIMAERA_INK $0
  Push $0
  Call un.ChimaeraHero

  !insertmacro CHIMAERA_NSD $1 Label 101 74 290 20 "$(chimaeraUninstallAsk)"
  SendMessage $1 ${WM_SETFONT} $ChimaeraTextFont 1
  !insertmacro CHIMAERA_INK $1

  ; A bare check box with its words in a label beside it: a themed check box
  ; draws its own text in the light theme's ink, unreadable on the dark ground.
  ; A click on the label toggles the box.
  !insertmacro CHIMAERA_NSD $ChimaeraDataCheckbox CheckBox 101 109 18 20 ""
  !insertmacro CHIMAERA_INK $ChimaeraDataCheckbox
  !insertmacro CHIMAERA_NSD $1 Label 123 110 268 20 "$(chimaeraDeleteData)"
  SendMessage $1 ${WM_SETFONT} $ChimaeraNoteFont 1
  !insertmacro CHIMAERA_INK $1
  ${NSD_OnClick} $1 un.ChimaeraToggleData
  !insertmacro CHIMAERA_NSD $1 Label 123 130 268 34 "$(chimaeraDeleteDataNote)"
  SendMessage $1 ${WM_SETFONT} $ChimaeraNoteFont 1
  !insertmacro CHIMAERA_MUTED $1
  ${NSD_OnClick} $1 un.ChimaeraToggleData

  !insertmacro CHIMAERA_NSD $1 Button 196 176 92 28 "$(chimaeraUninstall)"
  SendMessage $1 ${WM_SETFONT} $ChimaeraNoteFont 1
  ${NSD_OnClick} $1 un.ChimaeraConfirmGo
  !insertmacro CHIMAERA_NSD $2 Button 296 176 88 28 "$(^CancelBtn)"
  SendMessage $2 ${WM_SETFONT} $ChimaeraNoteFont 1
  ${NSD_OnClick} $2 un.ChimaeraConfirmCancel
  ${If} $ChimaeraDark = 1
    System::Call 'uxtheme::SetWindowTheme(p $ChimaeraDataCheckbox, w "DarkMode_Explorer", p 0)'
    System::Call 'uxtheme::SetWindowTheme(p r1, w "DarkMode_Explorer", p 0)'
    System::Call 'uxtheme::SetWindowTheme(p r2, w "DarkMode_Explorer", p 0)'
  ${EndIf}
  ${NSD_SetFocus} $1
  nsDialogs::Show
FunctionEnd

Function un.ChimaeraToggleData
  Pop $0
  ${NSD_GetState} $ChimaeraDataCheckbox $0
  ${If} $0 == ${BST_CHECKED}
    ${NSD_Uncheck} $ChimaeraDataCheckbox
  ${Else}
    ${NSD_Check} $ChimaeraDataCheckbox
  ${EndIf}
FunctionEnd

; The frame's Next and Cancel, hidden but enabled, do the rest.
Function un.ChimaeraConfirmGo
  Pop $0
  SendMessage $HWNDPARENT ${WM_COMMAND} 1 0
FunctionEnd

Function un.ChimaeraConfirmCancel
  Pop $0
  SendMessage $HWNDPARENT ${WM_COMMAND} 2 0
FunctionEnd

!define MUI_CUSTOMFUNCTION_GUIINIT ChimaeraWindowInit
!define MUI_CUSTOMFUNCTION_UNGUIINIT un.ChimaeraWindowInit
