; What the installer adds to Windows besides the files, and takes away again. Everything goes
; under SHCTX, which is HKCU for a per-user install: no administrator rights needed.
;
; Nothing here makes RaRix the default app for an archive type: it only offers itself, in
; "Open with" and in Settings > Apps > Default apps, and the choice stays with the user.

!define SR_PROGID "RaRix.Archive"
!define SR_EXE "$INSTDIR\${MAINBINARYNAME}.exe"
!define SR_CAPS "${MANUPRODUCTKEY}\Capabilities"

; What RaRix opens: MACRO for each of its types (the lists in src/main.rs, src/settings.rs and
; shell/src/lib.rs say the same)
!macro SR_EACH MACRO
  !insertmacro ${MACRO} "rar"
  !insertmacro ${MACRO} "zip"
  !insertmacro ${MACRO} "7z"
  !insertmacro ${MACRO} "tar"
  !insertmacro ${MACRO} "gz"
  !insertmacro ${MACRO} "tgz"
  !insertmacro ${MACRO} "bz2"
  !insertmacro ${MACRO} "tbz"
  !insertmacro ${MACRO} "tbz2"
  !insertmacro ${MACRO} "xz"
  !insertmacro ${MACRO} "txz"
  !insertmacro ${MACRO} "zst"
  !insertmacro ${MACRO} "tzst"
!macroend

!macro SR_TYPE EXT
  ; "Open with" for the type
  WriteRegStr SHCTX "Software\Classes\.${EXT}\OpenWithProgids" "${SR_PROGID}" ""
  WriteRegStr SHCTX "${SR_CAPS}\FileAssociations" ".${EXT}" "${SR_PROGID}"
  WriteRegStr SHCTX "Software\Classes\Applications\${MAINBINARYNAME}.exe\SupportedTypes" ".${EXT}" ""
!macroend

; Explorer's classic menu on such files, whatever app opens them; its words in $R7 and $R8. The app
; changes them along with its language (src/settings.rs)
!macro SR_VERBS EXT
  WriteRegStr SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.Extract" "MUIVerb" "$R7"
  WriteRegStr SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.Extract" "Icon" "$\"${SR_EXE}$\",0"
  WriteRegStr SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.Extract\command" "" "$\"${SR_EXE}$\" --extract $\"%1$\""
  WriteRegStr SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.ExtractHere" "MUIVerb" "$R8"
  WriteRegStr SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.ExtractHere" "Icon" "$\"${SR_EXE}$\",0"
  WriteRegStr SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.ExtractHere\command" "" "$\"${SR_EXE}$\" --extract-here $\"%1$\""
!macroend

!macro SR_UNTYPE EXT
  DeleteRegValue SHCTX "Software\Classes\.${EXT}\OpenWithProgids" "${SR_PROGID}"
  DeleteRegKey /ifempty SHCTX "Software\Classes\.${EXT}\OpenWithProgids"
  DeleteRegKey /ifempty SHCTX "Software\Classes\.${EXT}"
  !insertmacro SR_UNVERBS "${EXT}"
!macroend

!macro SR_UNVERBS EXT
  DeleteRegKey SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.Extract"
  DeleteRegKey SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell\RaRix.ExtractHere"
  DeleteRegKey /ifempty SHCTX "Software\Classes\SystemFileAssociations\.${EXT}\shell"
  DeleteRegKey /ifempty SHCTX "Software\Classes\SystemFileAssociations\.${EXT}"
!macroend

; "Compress to ZIP" in the classic menu of every file and folder. A command line in the registry
; starts once for each file selected, and would make as many archives; Windows hands the whole
; selection only to a COM class. So this is the class in rarix_shell.dll, which has the command's
; words too, in the language of the moment. Files and folders in one key, so that a selection of
; both is one selection.
!define SR_COMPRESS "Software\Classes\AllFilesystemObjects\shell\RaRix.Compress"
!define SR_COMPRESS_CLASS "{AE778438-8CDA-4082-B550-096B5FEC93E1}"

; CLSID keys are apart for 32-bit programs, such as this one; Tauri's template already chose the
; 64-bit ones (SetRegView)
!macro SR_ADD_COMPRESS
  WriteRegStr SHCTX "Software\Classes\CLSID\${SR_COMPRESS_CLASS}" "" "RaRix"
  WriteRegStr SHCTX "Software\Classes\CLSID\${SR_COMPRESS_CLASS}\InprocServer32" "" "$INSTDIR\rarix_shell.dll"
  WriteRegStr SHCTX "Software\Classes\CLSID\${SR_COMPRESS_CLASS}\InprocServer32" "ThreadingModel" "Apartment"
  WriteRegStr SHCTX "${SR_COMPRESS}" "ExplorerCommandHandler" "${SR_COMPRESS_CLASS}"
  WriteRegStr SHCTX "${SR_COMPRESS}" "MultiSelectModel" "Player"
  ; a double click must never run it
  WriteRegStr SHCTX "${SR_COMPRESS}" "NeverDefault" ""
!macroend

!macro SR_REMOVE_COMPRESS
  DeleteRegKey SHCTX "${SR_COMPRESS}"
  DeleteRegKey /ifempty SHCTX "Software\Classes\AllFilesystemObjects\shell"
  DeleteRegKey /ifempty SHCTX "Software\Classes\AllFilesystemObjects"
  DeleteRegKey SHCTX "Software\Classes\CLSID\${SR_COMPRESS_CLASS}"
!macroend

; The Windows 11 short menu takes commands only from packaged apps: a sparse package
; (shell\AppxManifest.xml) points a COM class at rarix_shell.dll. Unsigned, Windows accepts
; it only in Developer Mode; when it refuses, the classic commands (under "Show more options")
; stand in. Both at once would show each command twice in the long menu.
!define SR_PACKAGE "RaRix.ShellMenu"

; Runs a PowerShell command with the 64-bit PowerShell (the installer itself is 32-bit, and the
; Appx commands need the native one); $R9 gets its exit code. $R8 and $R9 are kept for the caller.
!macro SR_PS CMD
  Push $R8
  StrCpy $R8 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists $R8 +2
    StrCpy $R8 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  nsExec::Exec `"$R8" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "${CMD}"`
  Pop $R9
  Pop $R8
!macroend

; Explorer's helper process may still hold the old DLL: move it aside, it goes at the next restart.
!macro SR_FREE_DLL
  IfFileExists "$INSTDIR\rarix_shell.dll" 0 +4
    Delete "$INSTDIR\rarix_shell.dll.old"
    Rename "$INSTDIR\rarix_shell.dll" "$INSTDIR\rarix_shell.dll.old"
    Delete /REBOOTOK "$INSTDIR\rarix_shell.dll.old"
!macroend

!macro SR_REMOVE_PACKAGE
  Push $R9
  !insertmacro SR_PS "Get-AppxPackage -Name ${SR_PACKAGE} | Remove-AppxPackage"
  Pop $R9
!macroend

; The first builds were called SamtRar. Windows takes RaRix for another app, so an installed
; SamtRar would stay beside it, commands in Explorer's menu included: run its own uninstaller,
; and keep the list of recent archives.
!macro SR_RETIRE_SAMTRAR
  Push $R6
  Push $R7
  ReadRegStr $R7 SHCTX "Software\SamtRar\SamtRar" ""
  ${If} $R7 != ""
  ${AndIf} ${FileExists} "$R7\samtrar.exe"
  ${AndIf} ${FileExists} "$R7\uninstall.exe"
    !insertmacro CheckIfAppIsRunning "samtrar.exe" "SamtRar"
    ; `_?=` makes it run in place, so that ExecWait waits; it then cannot delete itself
    ExecWait '"$R7\uninstall.exe" /S _?=$R7' $R6
    ${If} $R6 == 0
      Delete "$R7\uninstall.exe"
      RMDir "$R7\shell"
      RMDir "$R7"
      DeleteRegKey SHCTX "Software\SamtRar\SamtRar"
      DeleteRegKey /ifempty SHCTX "Software\SamtRar"
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$LOCALAPPDATA\qa.samt.samtrar\recent.json"
  ${AndIfNot} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\recent.json"
    CreateDirectory "$LOCALAPPDATA\${BUNDLEID}"
    Rename "$LOCALAPPDATA\qa.samt.samtrar\recent.json" "$LOCALAPPDATA\${BUNDLEID}\recent.json"
  ${EndIf}
  Pop $R7
  Pop $R6
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro SR_RETIRE_SAMTRAR
  ; registered again after the files are there: lets go of the old DLL too
  !insertmacro SR_REMOVE_PACKAGE
  !insertmacro SR_FREE_DLL
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro SR_REMOVE_PACKAGE
  ; Windows made it next to the manifest when the package was registered, and leaves it there
  RMDir /r "$INSTDIR\shell\microsoft.system.package.metadata"
  !insertmacro SR_FREE_DLL
  ; Explorer itself holds the DLL once it showed the classic menu, and only an administrator can
  ; have a file deleted at the next restart: out of the install folder with it, to the temporary files
  ${If} ${FileExists} "$INSTDIR\rarix_shell.dll.old"
    Push $R9
    GetTempFileName $R9
    Delete "$R9"
    Rename "$INSTDIR\rarix_shell.dll.old" "$R9"
    Pop $R9
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "Software\Classes\${SR_PROGID}" "" "Archive"
  WriteRegStr SHCTX "Software\Classes\${SR_PROGID}\DefaultIcon" "" "$\"${SR_EXE}$\",0"
  WriteRegStr SHCTX "Software\Classes\${SR_PROGID}\shell\open\command" "" "$\"${SR_EXE}$\" $\"%1$\""
  WriteRegStr SHCTX "Software\Classes\Applications\${MAINBINARYNAME}.exe" "FriendlyAppName" "${PRODUCTNAME}"
  WriteRegStr SHCTX "Software\Classes\Applications\${MAINBINARYNAME}.exe\shell\open\command" "" "$\"${SR_EXE}$\" $\"%1$\""
  WriteRegStr SHCTX "${SR_CAPS}" "ApplicationName" "${PRODUCTNAME}"
  WriteRegStr SHCTX "${SR_CAPS}" "ApplicationDescription" "Opens RAR, ZIP, 7z, TAR and GZ archives, and creates ZIP and 7z"
  WriteRegStr SHCTX "Software\RegisteredApplications" "${PRODUCTNAME}" "${SR_CAPS}"
  Push $R9
  !insertmacro SR_PS "$$ErrorActionPreference = 'Stop'; Add-AppxPackage -Register '$INSTDIR\shell\AppxManifest.xml' -ExternalLocation '$INSTDIR' -ForceUpdateFromAnyVersion"
  ${If} $R9 == 0
    ; in the short menu now: drop classic commands an earlier install left
    !insertmacro SR_EACH SR_UNVERBS
    !insertmacro SR_REMOVE_COMPRESS
  ${Else}
    Push $R7
    Push $R8
    StrCpy $R7 ""
    ClearErrors
    FileOpen $R8 "$LOCALAPPDATA\${BUNDLEID}\settings.json" r
    ${IfNot} ${Errors}
      FileRead $R8 $R7
      FileClose $R8
      StrCpy $R7 $R7 15
    ${EndIf}
    ${If} $R7 == '{"language":"ar'
      StrCpy $R7 "استخراج إلى مجلد باسمه"
      StrCpy $R8 "استخراج هنا"
    ${Else}
      StrCpy $R7 "Extract to its own folder"
      StrCpy $R8 "Extract here"
    ${EndIf}
    !insertmacro SR_EACH SR_VERBS
    !insertmacro SR_ADD_COMPRESS
    Pop $R8
    Pop $R7
  ${EndIf}
  Pop $R9
  !insertmacro SR_EACH SR_TYPE
  ; tell Explorer the menus changed
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  !insertmacro SR_EACH SR_UNTYPE
  !insertmacro SR_REMOVE_COMPRESS
  DeleteRegValue SHCTX "Software\RegisteredApplications" "${PRODUCTNAME}"
  DeleteRegKey SHCTX "${SR_CAPS}"
  DeleteRegKey /ifempty SHCTX "${MANUPRODUCTKEY}"
  DeleteRegKey /ifempty SHCTX "${MANUKEY}"
  DeleteRegKey SHCTX "Software\Classes\Applications\${MAINBINARYNAME}.exe"
  DeleteRegKey SHCTX "Software\Classes\${SR_PROGID}"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend
