; makensis /DVERSION=x.y.z /DSTAGE=... /DOUTPUT=... [/DTEST_ID=...] desktop-windows.nsi
Unicode true
RequestExecutionLevel user
AllowSkipFiles off
SetCompressor /SOLID lzma

!include LogicLib.nsh
!include FileFunc.nsh
!include WordFunc.nsh
!include x64.nsh
!include Win\COM.nsh
!include Win\WinNT.nsh
!include Win\WinError.nsh

!ifdef TEST_ID
    !define APP "Ripcord-Test-${TEST_ID}"
    !define ELECTRON_KEY "Software\${APP}-Electron"
    !define DESKTOP_DIR "$TEMP"
!else
    !define APP "Ripcord"
    ; electron-builder's per-user installation key for com.sharkord.desktop.
    !define ELECTRON_KEY "Software\c34121fb-2780-5890-a83d-7710d76560a8"
    !define DESKTOP_DIR "$DESKTOP"
!endif
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP}"
!define LEGACY "${APP} (Legacy)"
!define ALTERNATE "${APP} Desktop"
!define LINK "$SMPROGRAMS\$displayName.lnk"
!define MARKER "ripcord-installed.txt"
!define JOURNAL "$INSTDIR\ripcord-setup.txt"

Name "${APP} ${VERSION}"
OutFile "${OUTPUT}"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP} Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2025 Ripcord Team"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Var work
Var installed
Var newDir
Var token
Var pending
Var displayName
Var createdLink
Var movedMenu
Var movedDesktop
Var updatePid
Var restart

; Ignore NSIS's /D= and uninstaller _?= overrides. Hold the mutex until
; process exit, including the wait for the app and any rollback.
!macro Init prefix
Function ${prefix}.onInit
    SetShellVarContext current
    SetRegView 64
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\${APP}"
    ${IfNot} ${IsNativeAMD64}
        MessageBox MB_ICONSTOP "${APP} requires x64 Windows." /SD IDOK
        Abort
    ${EndIf}
!ifdef TEST_ID
    StrLen $0 "${TEST_ID}"
    System::Call 'shlwapi::StrSpnW(w "${TEST_ID}", w "0123456789abcdefABCDEF") i.r1'
    ${If} $0 != 32
    ${OrIf} $1 != 32
        Abort
    ${EndIf}
!endif
    ; Recovery must not race an active transaction in another login session.
    System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Global\${APP}-Setup") p.r0 ?e'
    Pop $1
    ${If} $0 = 0
    ${OrIf} $1 = ${ERROR_ALREADY_EXISTS}
        MessageBox MB_ICONSTOP "Another ${APP} setup is running." /SD IDOK
        Abort
    ${EndIf}
FunctionEnd
!macroend
!insertmacro Init ""
!insertmacro Init "un"

; Only accept the updater's exact argument forms. Round-tripping the PID
; rejects zero, signs, trailing junk and values that overflow a DWORD.
Function WaitForApp
    ${GetParameters} $0
    StrCmp $0 "" done
    StrCmp $0 "/S" done
    ${GetOptions} $0 "/UPDATEPID=" $1
    IntFmt $updatePid "%u" $1
    StrCmp $updatePid 0 failed
    StrCmp $0 "/S /UPDATEPID=$updatePid" wait
    StrCmp $0 "/S /UPDATEPID=$updatePid /RESTART" 0 failed
    StrCpy $restart 1
wait:
    System::Call 'kernel32::OpenProcess(i ${SYNCHRONIZE}, i 0, i $updatePid) p.r0 ?e'
    Pop $1
    ${If} $0 = 0
        ; A fast quit can finish before setup even opens the process.
        StrCmp $1 ${ERROR_INVALID_PARAMETER} done failed
    ${EndIf}
    System::Call 'kernel32::WaitForSingleObject(p r0, i 30000) i.r1'
    System::Call 'kernel32::CloseHandle(p r0)'
    StrCmp $1 0 done
failed:
    Abort "Invalid update command or ${APP} did not exit."
done:
FunctionEnd

; Never enumerate the directory as a payload. Other files belong to the user.
!macro Notices action
    !insertmacro ${action} "Figtree-LICENSE.txt"
    !insertmacro ${action} "LiveKit-H264-LICENSE.txt"
    !insertmacro ${action} "DPDFNet-LICENSE.txt"
    !insertmacro ${action} "onnxruntime-LICENSE.txt"
    !insertmacro ${action} "NOTICE.txt"
!macroend

!macro Files action
    ; Take the executable out of service first and publish it last.
    !if "${action}" == "Backup"
        !insertmacro ${action} "Ripcord.exe"
    !endif
    !insertmacro ${action} "Uninstall.exe"
    !insertmacro ${action} "${MARKER}"
    !insertmacro Notices ${action}
    !if "${action}" != "Backup"
        !insertmacro ${action} "Ripcord.exe"
    !endif
!macroend

!macro Extract file
    File "${STAGE}\${file}"
!macroend

; Only ERROR_FILE_NOT_FOUND means a payload was removed. Access denied,
; missing parents and reparse points must never be treated as absence.
!macro Probe path failure
    System::Call 'kernel32::GetFileAttributesW(w "${path}") i.r0 ?e'
    Pop $1
    ${If} $0 = -1
        StrCmp $1 ${ERROR_FILE_NOT_FOUND} 0 ${failure}
    ${Else}
        IntOp $1 $0 & ${FILE_ATTRIBUTE_REPARSE_POINT}
        StrCmp $1 0 0 ${failure}
    ${EndIf}
!macroend

!macro CheckFile path failure
    !insertmacro Probe "${path}" ${failure}
    ${If} $0 != -1
        ; A running image may be renameable. Require exclusive write access.
        IntOp $1 $0 & 0x11 ; read-only or directory
        StrCmp $1 0 0 ${failure}
        System::Call 'kernel32::CreateFileW(w "${path}", i ${GENERIC_WRITE}, i 0, p 0, i 3, i 0, p 0) p.r1'
        IntCmp $1 -1 ${failure}
        System::Call 'kernel32::CloseHandle(p r1)'
    ${EndIf}
!macroend

!macro Backup file
    !insertmacro CheckFile "$INSTDIR\${file}" restore
    ${If} $0 != -1
        Rename "$INSTDIR\${file}" "$work\${file}.old"
        IfErrors restore
    ${EndIf}
!macroend

!macro Publish file
    Rename "$work\${file}" "$INSTDIR\${file}"
    IfErrors restore
!macroend

!macro Undo file
    !insertmacro Probe "$work\${file}" blocked
    ${If} $0 = -1
        !insertmacro CheckFile "$INSTDIR\${file}" blocked
        ${If} $0 != -1
            Rename "$INSTDIR\${file}" "$work\${file}"
            IfErrors blocked
        ${EndIf}
    ${EndIf}
!macroend

!macro Restore file
    !insertmacro CheckFile "$work\${file}.old" blocked
    ${If} $0 != -1
        Rename "$work\${file}.old" "$INSTDIR\${file}"
        IfErrors blocked
    ${EndIf}
!macroend

!macro ReadRecord path failure
    !insertmacro CheckFile "${path}" ${failure}
    ClearErrors
    FileOpen $0 "${path}" r
    IfErrors ${failure}
    FileRead $0 $3
    FileSeek $0 0 END $2
    FileClose $0
    IfErrors ${failure}
    StrLen $1 $3
    StrCmp $1 $2 0 ${failure}
!macroend

!macro WriteRecord path value
    FileOpen $0 "${path}" w
    IfErrors failed
    FileWrite $0 "${value}"
    FileClose $0
    IfErrors failed
!macroend

; During backup either ownership file may already have moved. Check both
; versions before restoring any file, including on a second recovery attempt.
!macro VerifyOwner source failure
    StrCpy $5 "$INSTDIR\${MARKER}"
    StrCpy $6 "$INSTDIR\Uninstall.exe"
    !if "${source}" == "saved"
        StrCpy $5 "$work\${MARKER}.old"
        StrCpy $6 "$work\Uninstall.exe.old"
    !else if "${source}" == "backup"
        !insertmacro Probe "$work\${MARKER}.old" ${failure}
        ${If} $0 != -1
            StrCpy $5 "$work\${MARKER}.old"
        ${EndIf}
        !insertmacro Probe "$work\Uninstall.exe.old" ${failure}
        ${If} $0 != -1
            StrCpy $6 "$work\Uninstall.exe.old"
        ${EndIf}
    !endif
    !insertmacro ReadRecord "$5" ${failure}
    StrCmp $3 $installed 0 ${failure}
    !insertmacro CheckFile "$6" ${failure}
    ${GetFileVersion} "$6" $0
    StrCmp $0 "$installed.0" 0 ${failure}
!macroend

!macro Clean file
    Delete "$work\${file}"
    Delete "$work\${file}.old"
!macroend

!macro Transactions prefix
Function ${prefix}Cleanup
    ; Never reuse a directory: a scanner may still have a file open, or a
    ; user may have left other files there. Only remove our own known names.
    ${If} $work != ""
    ${AndIf} $pending == ""
        SetOutPath "$LOCALAPPDATA\Programs"
        !insertmacro Probe "$work" leave
        !insertmacro Files Clean
        Delete "$work\shortcut.lnk"
        Delete "$work\previous.txt"
        Delete "$work\publishing.txt"
        Delete "$work\uninstalling.txt"
        Delete "$work\journal.tmp"
        RMDir "$work"
leave:
        StrCpy $work ""
    ${EndIf}
    ClearErrors
FunctionEnd

; The live journal and sibling receipt are written before the first rename.
; A rename of the receipt separates backup from publishing. Rollback reverses
; that transition before restoring originals, so it too can be interrupted.
Function ${prefix}Recover
    StrCpy $pending 1
    !insertmacro ReadRecord "${JOURNAL}" blocked
    StrCpy $4 $3
    StrCpy $token $4 8
    IntFmt $0 "%08X" "0x$token"
    StrCmp $0 $token 0 blocked
    StrCpy $work "$INSTDIR.setup-$token"
    !insertmacro Probe "$work" blocked
    StrCmp $0 -1 blocked
    IntOp $0 $0 & ${FILE_ATTRIBUTE_DIRECTORY}
    StrCmp $0 0 blocked
    !insertmacro Probe "$work\publishing.txt" blocked
    ${If} $0 != -1
        StrCmp $installed "" blocked
        !insertmacro ReadRecord "$work\publishing.txt" blocked
        StrCmp $3 "${APP}:$4" 0 blocked
        ${If} $4 != "$token:$installed"
            ; DisplayVersion is the commit point. A newer live installation
            ; must never be rolled back to the backups of an earlier one.
            !insertmacro VerifyOwner live blocked
            Goto finish
        ${EndIf}
        !insertmacro VerifyOwner saved blocked
        !insertmacro Files Undo
        Rename "$work\publishing.txt" "$work\previous.txt"
        IfErrors blocked
    ${EndIf}
    !insertmacro Probe "$work\uninstalling.txt" blocked
    ${If} $0 != -1
        !insertmacro ReadRecord "$work\uninstalling.txt" blocked
    ${Else}
        StrCmp $installed "" blocked
        !insertmacro ReadRecord "$work\previous.txt" blocked
    ${EndIf}
    StrCmp $3 "${APP}:$4" 0 blocked
    ${If} $installed == ""
        ; Uninstall committed but cleanup was interrupted. Never restore files
        ; after registration is gone. Require both originals in the backup.
        System::Call 'advapi32::RegOpenKeyExW(p 0x80000001, w "${KEY}", i 0, i 0x20119, *p .r0) i.r1'
        StrCmp $1 ${ERROR_FILE_NOT_FOUND} 0 blocked
        StrCpy $installed $4 "" 9
        StrCmp $4 "$token:$installed" 0 blocked
        !insertmacro VerifyOwner saved blocked
        StrCpy $installed ""
        Goto finish
    ${EndIf}
    StrCmp $4 "$token:$installed" 0 blocked
    !insertmacro VerifyOwner backup blocked
    !insertmacro Files Restore
    !insertmacro CheckFile "$work\shortcut.lnk" blocked
    ${If} $0 != -1
        Rename "$work\shortcut.lnk" "${LINK}"
        IfErrors blocked
    ${EndIf}
finish:
    Delete "${JOURNAL}"
    IfErrors blocked
    StrCpy $pending ""
    Call ${prefix}Cleanup
    Return
blocked:
    MessageBox MB_ICONSTOP "Cannot recover ${APP}. Close the app and retry setup. Keep ${JOURNAL} and the backup files in $work for recovery." /SD IDOK
    Abort
FunctionEnd
!macroend
!insertmacro Transactions ""
!insertmacro Transactions "un."

!macro Begin prefix
    CreateDirectory "$LOCALAPPDATA\Programs"
    !insertmacro Probe "$LOCALAPPDATA\Programs" failed
    ClearErrors
    ReadRegStr $0 HKCU "${KEY}" "InstallLocation"
    ReadRegStr $1 HKCU "${KEY}" "UninstallString"
    ReadRegStr $displayName HKCU "${KEY}" "DisplayName"
    ReadRegStr $installed HKCU "${KEY}" "DisplayVersion"
    ${If} $installed != ""
        IfErrors failed
        StrCmp $0 $INSTDIR 0 failed
        StrCmp $1 '"$INSTDIR\Uninstall.exe"' 0 failed
        ; Recovery and uninstall use this name as a shortcut filename.
        StrCmp $displayName "${APP}" +2
        StrCmp $displayName "${ALTERNATE}" 0 failed
    ${EndIf}
    !insertmacro Probe "$INSTDIR" failed
    ${If} $0 = -1
        StrCpy $newDir 1
    ${Else}
        IntOp $0 $0 & ${FILE_ATTRIBUTE_DIRECTORY}
        StrCmp $0 0 failed
        !insertmacro Probe "${JOURNAL}" failed
        ${If} $0 != -1
            Call ${prefix}Recover
            ${If} $installed == ""
                RMDir "$INSTDIR"
                IfErrors failed
                StrCpy $newDir 1
            ${EndIf}
        ${Else}
            StrCmp $installed "" failed
        ${EndIf}
        ${If} $newDir != 1
            !insertmacro VerifyOwner live failed
        ${EndIf}
    ${EndIf}
    ; Only use a newly created directory. Unmarked .setup leftovers, including
    ; ones from older installers, are neither trusted nor required to be empty.
    System::Call 'kernel32::GetTickCount() i.r0'
    IntFmt $token "%08X" $0
    System::Call 'kernel32::CreateDirectoryW(w "$INSTDIR.setup-$token", p 0) i.r0'
    StrCmp $0 0 failed
    StrCpy $work "$INSTDIR.setup-$token"
    ClearErrors
!macroend

!macro SaveOld
    !insertmacro WriteRecord "$work\previous.txt" "${APP}:$token:$installed"
    !insertmacro WriteRecord "$work\journal.tmp" "$token:$installed"
    Rename "$work\journal.tmp" "${JOURNAL}"
    IfErrors failed
    StrCpy $pending 1
    !insertmacro Files Backup
!macroend

; Read the stored path without resolving, launching or repairing the shortcut.
!macro CheckElectronLink path
    !insertmacro CheckFile "${path}" alternate
    StrCpy $3 ""
    !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
    ${If} $0 P<> 0
        ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1)'
        ${If} $1 P<> 0
            ${IPersistFile::Load} $1 '("${path}",${STGM_READ}).r2'
            ${IUnknown::Release} $1 ""
            ${If} $2 = 0
                ${IShellLink::GetPath} $0 '(.r3,${NSIS_MAX_STRLEN},0,4).r2' ; SLGP_RAWPATH
            ${EndIf}
        ${EndIf}
        ${IUnknown::Release} $0 ""
    ${EndIf}
    StrCmp $3 "$4\Ripcord.exe" 0 alternate
!macroend

Function .onInstFailed
    Call Cleanup
FunctionEnd

Section
    Call WaitForApp
    !insertmacro Begin ""
    ${If} $newDir == 1
        ; A delayed update must not resurrect a removed installation.
        StrCmp $updatePid "" 0 failed
    ${EndIf}
    ${If} $installed != ""
        ; With no directory there is no embedded file version to cross-check.
        ; Accept only the canonical numeric version this installer writes.
        ${If} $newDir == 1
            ${WordFind} "$installed" "." "+1" $0
            ${WordFind} "$installed" "." "+2" $1
            ${WordFind} "$installed" "." "+3" $2
            IntOp $0 $0 & 0xffff
            IntOp $1 $1 & 0xffff
            IntOp $2 $2 & 0xffff
            StrCmp $installed "$0.$1.$2" 0 failed
        ${EndIf}
        ${VersionCompare} "${VERSION}" "$installed" $0
        StrCmp $0 2 failed
        ${If} $newDir != 1
            StrCmp $0 1 0 failed
        ${EndIf}
    ${EndIf}

    ClearErrors
    SetOutPath "$work"
    IfErrors failed
    !insertmacro Notices Extract
    File "${STAGE}\Ripcord.exe"
    WriteUninstaller "$work\Uninstall.exe"
    IfErrors failed
    ${GetFileVersion} "$work\Uninstall.exe" $0
    StrCmp $0 "${VERSION}.0" 0 failed
    !insertmacro WriteRecord "$work\${MARKER}" "${VERSION}"
    SetOutPath "$LOCALAPPDATA\Programs"

    ${If} $newDir != 1
        !insertmacro SaveOld
        Rename "$work\previous.txt" "$work\publishing.txt"
        IfErrors restore
        !insertmacro Files Publish
    ${EndIf}
    ${If} $installed == ""
        StrCpy $displayName "${APP}"
        ; Electron's uninstaller deletes both paths by name, even after a
        ; manual rename. Only claim that name if we can migrate its links.
        ReadRegStr $4 HKCU "${ELECTRON_KEY}" "InstallLocation"
        ReadRegStr $0 HKCU "${ELECTRON_KEY}" "ShortcutName"
        ReadRegStr $1 HKCU "${ELECTRON_KEY}" "MenuDirectory"
        ClearErrors
        ${If} $0 == "${APP}"
        ${AndIf} $1 == ""
            IfFileExists "${LINK}" 0 alternate
            StrCmp $4 "" alternate
            IfFileExists "$4\Ripcord.exe" 0 alternate
            IfFileExists "$SMPROGRAMS\${LEGACY}.lnk" alternate
            IfFileExists "${DESKTOP_DIR}\${LEGACY}.lnk" alternate
            !insertmacro CheckElectronLink "${LINK}"
            ${If} ${FileExists} "${DESKTOP_DIR}\${APP}.lnk"
                !insertmacro CheckElectronLink "${DESKTOP_DIR}\${APP}.lnk"
                Rename "${DESKTOP_DIR}\${APP}.lnk" "${DESKTOP_DIR}\${LEGACY}.lnk"
                IfErrors failed
                StrCpy $movedDesktop 1
            ${EndIf}
            Rename "${LINK}" "$SMPROGRAMS\${LEGACY}.lnk"
            IfErrors failed
            StrCpy $movedMenu 1
            WriteRegStr HKCU "${ELECTRON_KEY}" "ShortcutName" "${LEGACY}"
            IfErrors failed
        ${ElseIf} ${FileExists} "${LINK}"
alternate:
            ClearErrors
            StrCpy $displayName "${ALTERNATE}"
            ${If} ${FileExists} "${LINK}"
                MessageBox MB_ICONSTOP "The name ${APP} is already in use. Rename the existing ${ALTERNATE} shortcut in the Start menu and retry setup." /SD IDOK
                Abort
            ${EndIf}
        ${EndIf}
    ${EndIf}
    ${If} $newDir == 1
    ${AndIfNot} ${FileExists} "${LINK}"
        ; Claim the link and HKCU key without overwriting existing entries,
        ; even if they appeared while extracting the payload.
        StrCpy $OUTDIR "$INSTDIR"
        CreateShortcut "$work\shortcut.lnk" "$INSTDIR\Ripcord.exe"
        SetOutPath "$LOCALAPPDATA\Programs"
        IfErrors failed
        Rename "$work\shortcut.lnk" "${LINK}"
        IfErrors failed
        StrCpy $createdLink 1
    ${EndIf}
    ${If} $installed == ""
        StrCmp $createdLink 1 0 failed
        System::Call 'advapi32::RegCreateKeyExW(p 0x80000001, w "${KEY}", i 0, p 0, i 0, i 0x102, p 0, *p .r0, *i .r1) i.r2'
        StrCmp $2 0 0 unlink
        System::Call 'advapi32::RegCloseKey(p r0)'
        StrCmp $1 1 0 unlink ; REG_CREATED_NEW_KEY
        WriteRegStr HKCU "${KEY}" "DisplayName" "$displayName"
        WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\Ripcord.exe"
        WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
        WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
        WriteRegDWORD HKCU "${KEY}" "NoModify" 1
        WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
        IfErrors unregister
    ${EndIf}
    WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
    IfErrors unregister
    ${If} $newDir == 1
        ; A fresh install has no originals to back up. Publish the entire
        ; staged directory in one rename, never a partially populated folder.
        Rename "$work" "$INSTDIR"
        ${If} ${Errors}
            StrCmp $installed "" unregister
            WriteRegStr HKCU "${KEY}" "DisplayVersion" "$installed"
            Goto unlink
        ${EndIf}
        StrCpy $work ""
    ${Else}
        Delete "${JOURNAL}"
        IfErrors +2
        StrCpy $pending ""
    ${EndIf}
    Call Cleanup
    ${If} $restart == 1
        SetOutPath "$INSTDIR"
        Exec '"$INSTDIR\Ripcord.exe"'
    ${EndIf}
    Goto done

unregister:
    StrCmp $installed "" 0 unlink
    DeleteRegKey HKCU "${KEY}"
unlink:
!ifdef TEST_ID
    ; Hold a real sharing lock through rollback, without racing the test runner.
    IfFileExists "$TEMP\${APP}-lock-menu" 0 +2
        FileOpen $9 "${LINK}" r
    IfFileExists "$TEMP\${APP}-lock-desktop" 0 +2
        FileOpen $9 "${DESKTOP_DIR}\${LEGACY}.lnk" r
!endif
    ${If} $createdLink == 1
        Delete "${LINK}"
    ${EndIf}
restore:
    ClearErrors
    ${If} $pending == 1
        Call Recover
    ${EndIf}
failed:
    ; Electron has one ShortcutName for both links. Restore the name last,
    ; and put any restored links back under Legacy if a later step fails.
    ClearErrors
    ${If} $movedMenu == 1
        Rename "$SMPROGRAMS\${LEGACY}.lnk" "$SMPROGRAMS\${APP}.lnk"
        IfErrors shortcutsBlocked
    ${EndIf}
    ${If} $movedDesktop == 1
        Rename "${DESKTOP_DIR}\${LEGACY}.lnk" "${DESKTOP_DIR}\${APP}.lnk"
        IfErrors keepLegacyMenu
    ${EndIf}
    ${If} $movedMenu == 1
        WriteRegStr HKCU "${ELECTRON_KEY}" "ShortcutName" "${APP}"
        ${If} ${Errors}
            ; The original write to Legacy may itself have failed.
            ReadRegStr $0 HKCU "${ELECTRON_KEY}" "ShortcutName"
            StrCmp $0 "${APP}" reportFailure
            ${If} $movedDesktop == 1
                Rename "${DESKTOP_DIR}\${APP}.lnk" "${DESKTOP_DIR}\${LEGACY}.lnk"
            ${EndIf}
            Goto keepLegacyMenu
        ${EndIf}
    ${EndIf}
reportFailure:
    MessageBox MB_ICONSTOP "Cannot install ${APP} ${VERSION}. Close the app and check for a newer version or an existing installation." /SD IDOK
    Abort
keepLegacyMenu:
    ${If} $movedMenu == 1
        Rename "$SMPROGRAMS\${APP}.lnk" "$SMPROGRAMS\${LEGACY}.lnk"
    ${EndIf}
shortcutsBlocked:
    StrCpy $0 "$SMPROGRAMS"
    ${If} $movedDesktop == 1
        StrCpy $0 "$0$\r$\n${DESKTOP_DIR}"
    ${EndIf}
    MessageBox MB_ICONSTOP "Setup failed and couldn't restore the old shortcuts. Check ${APP} and ${LEGACY} in:$\r$\n$\r$\n$0$\r$\n$\r$\nKeep the shortcuts to the old app. If a shortcut points to the missing file below, move that shortcut aside before retrying setup:$\r$\n$\r$\n$INSTDIR\Ripcord.exe" /SD IDOK
    Abort
done:
SectionEnd

Section "Uninstall"
    !insertmacro Begin "un."
    StrCmp $newDir 1 failed
    StrCmp $installed "${VERSION}" 0 failed
    !insertmacro SaveOld
    !insertmacro CheckFile "${LINK}" restore
    ${If} $0 != -1
        Rename "${LINK}" "$work\shortcut.lnk"
        IfErrors restore
    ${EndIf}
    Rename "$work\previous.txt" "$work\uninstalling.txt"
    IfErrors restore
    DeleteRegKey HKCU "${KEY}"
    IfErrors restore
    Delete "${JOURNAL}"
    IfErrors failed
    StrCpy $pending ""
    Call un.Cleanup
    RMDir "$INSTDIR"
    Goto done
restore:
    Call un.Recover
failed:
    Call un.Cleanup
    MessageBox MB_ICONSTOP "Cannot uninstall ${APP}. Close the app and run the installed uninstaller again." /SD IDOK
    Abort
done:
SectionEnd
