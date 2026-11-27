; Heavy data lives in the install folder: client versions (client\) and files from servers (Cache\files). Technical data
; lives in %LOCALAPPDATA%\DarqlineMP: settings, remembered server keys and passwords, this computer's credentials, the
; saved server list, logs, CEF profiles (Cache). See docs/client-manifest.md.
; Heavy data goes with the launcher. In the install folder only a folder DarqlineMP made goes, the one with the
; .darqlinemp marker: the player may have installed into a folder where another program keeps a client\ or a Cache\.
; %LOCALAPPDATA%\DarqlineMP is DarqlineMP's own, and launchers up to 0.1.0-alpha.2 kept heavy data there whatever the
; install folder. Technical data goes only with "Delete the application data". An update runs this uninstaller with
; /UPDATE and keeps everything.
; The install folder holds the launcher and the client versions. Outside the profile it would inherit the ACL of its
; drive, under which another account could replace them. Before a file is copied:
; - Neither the folder nor one above may be a link, whose target's folders above would go unchecked, and no folder
;   above may let another account rename or replace the install folder (delete it or what is in it, or change its
;   permissions or owner); a volume's root can't be renamed. The launcher checks the same at every start.
; - The folder gets this account as its owner (an owner may always change the permissions) and an ACL of its own that
;   what is made in it inherits: full access for SYSTEM, Administrators and this account. Nothing else in it changes.
;   An empty folder, which the template's SetOutPath may just have made with its parent's ACL, is removed and made
;   again with these permissions from its first moment: another account may have put a file in it or opened it in the
;   meantime, and then it can't be removed, or its name is taken again, and the setup stops.
; - The launcher and its uninstaller are set aside as `.old`, deleted after the copy: an overwritten file would keep its
;   permissions, and a hard link would carry the new file elsewhere; the new ones inherit the folder's. An `.old`
;   already there is the backup of a setup that was cut off (a rename is atomic, so it is a whole file), and what stands
;   in its place, perhaps half copied, is deleted instead. A setup that fails from there on, or ends without both new
;   files, puts every `.old` back.
; The launcher checks the rest (client\ and Cache\files) at every start. Low-level calls in this process: no icacls,
; which antivirus takes for malware. Only an empty folder or one of an earlier install (with the launcher in it, or the
; folder recorded for this account) is taken. A folder whose permissions can't be set (a drive without them) stops the
; setup.
!define DLMP_TRUSTED_INSTALLER "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
; 1 from the moment the launcher and its uninstaller are set aside, and the launcher's path: the template defines its
; name after it includes this file, so only a macro, expanded later, can use the name.
Var DlmpMovedAside
Var DlmpLauncher

; FILE.old becomes the backup of FILE; the setup stops when FILE can't make room for the new one.
!macro DLMP_SET_ASIDE FILE
  ${If} ${FileExists} "${FILE}.old"
    Delete "${FILE}"
  ${Else}
    Rename "${FILE}" "${FILE}.old"
  ${EndIf}
  ${If} ${FileExists} "${FILE}"
    MessageBox MB_ICONSTOP "Setup couldn't replace the DarqlineMP files in $INSTDIR. Close DarqlineMP and run the installer again." /SD IDOK
    Abort
  ${EndIf}
!macroend

; RESULT = 1 when the folder FOLDER holds anything. Uses $3 and $4.
!macro DLMP_HOLDS_ANY FOLDER RESULT
  StrCpy ${RESULT} 0
  FindFirst $3 $4 "${FOLDER}\*.*"
  ${DoWhile} $4 != ""
    ${If} $4 != "."
    ${AndIf} $4 != ".."
      StrCpy ${RESULT} 1
    ${EndIf}
    FindNext $3 $4
  ${Loop}
  FindClose $3
!macroend

!macro DLMP_PUT_BACK FILE
  ${If} ${FileExists} "${FILE}.old"
    Delete "${FILE}"
    Rename "${FILE}.old" "${FILE}"
  ${EndIf}
!macroend

; RESULT = 1 when the SID at the address SID is this account ($7), SYSTEM, Administrators, TrustedInstaller, or the
; placeholder an ACE names for the creator or the owner of an object. Uses $8 and $9.
!macro DLMP_TRUSTED_SID SID RESULT
  StrCpy ${RESULT} 0
  System::Call 'advapi32::ConvertSidToStringSidW(p ${SID}, *p .r9) i .r8'
  ${If} $8 <> 0
    System::Call 'kernel32::lstrcpynW(w .r8, p r9, i ${NSIS_MAX_STRLEN})'
    System::Call 'kernel32::LocalFree(p r9)'
    ${If} $8 == $7
    ${OrIf} $8 == "S-1-5-18"
    ${OrIf} $8 == "S-1-5-32-544"
    ${OrIf} $8 == "${DLMP_TRUSTED_INSTALLER}"
    ${OrIf} $8 == "S-1-3-0"
    ${OrIf} $8 == "S-1-3-4"
      StrCpy ${RESULT} 1
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $R0 HKCU "${MANUPRODUCTKEY}" ""
  ${If} ${FileExists} "$INSTDIR\*.*"
  ${AndIfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
  ${AndIf} $R0 != $INSTDIR
    !insertmacro DLMP_HOLDS_ANY "$INSTDIR" $2
    ${If} $2 = 1
      MessageBox MB_ICONSTOP "Choose an empty folder, or the folder of an earlier DarqlineMP install: $INSTDIR holds other files." /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
  ; The launcher must not run while its file is moved; the check below in the template finds nothing then.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ; This account's SID as a string ($7), from the token of this process.
  StrCpy $7 ""
  System::Call 'advapi32::OpenProcessToken(p -1, i 8, *p .r6) i .r0'
  ${If} $0 <> 0
    System::Call 'advapi32::GetTokenInformation(p r6, i 1, p 0, i 0, *i .r7)'
    System::Alloc $7
    Pop $8
    System::Call 'advapi32::GetTokenInformation(p r6, i 1, p r8, i r7, *i .r7) i .r0'
    StrCpy $7 ""
    ${If} $0 <> 0
      System::Call '*$8(p .r9)'
      System::Call 'advapi32::ConvertSidToStringSidW(p r9, *p .r9) i .r0'
      ${If} $0 <> 0
        System::Call 'kernel32::lstrcpynW(w .r7, p r9, i ${NSIS_MAX_STRLEN})'
        System::Call 'kernel32::LocalFree(p r9)'
      ${EndIf}
    ${EndIf}
    System::Free $8
    System::Call 'kernel32::CloseHandle(p r6)'
  ${EndIf}
  ${If} $7 == ""
    MessageBox MB_ICONSTOP "Your Windows account can't be read." /SD IDOK
    Abort
  ${EndIf}

  ; The folder and the ones above, up to the volume's root: no link (FILE_ATTRIBUTE_REPARSE_POINT), and above, a
  ; trusted owner and no ACE that applies to the folder itself and gives anyone else a right in R4. $R1 = 2 marks a
  ; link, 0 a folder that fails, and $R0 is that folder.
  StrCpy $R1 1
  StrCpy $R0 "$INSTDIR"
  System::Call 'kernel32::GetFileAttributesW(w R0) i .r0'
  IntOp $0 $0 & 0x400
  ${IfThen} $0 <> 0 ${|} StrCpy $R1 2 ${|}
  ${DoWhile} $R1 = 1
    ${GetParent} "$R0" $R0
    ${If} $R0 == ""
      ${Break}
    ${EndIf}
    StrCpy $R2 "$R0"
    StrLen $R3 "$R0"
    ${If} $R3 = 2
      ; "D:", the root: it can't be renamed. FILE_DELETE_CHILD, WRITE_DAC, WRITE_OWNER, GENERIC_ALL.
      StrCpy $R2 "$R0\"
      StrCpy $R4 0x100C0040
    ${Else}
      ; The same and DELETE.
      StrCpy $R4 0x100D0040
    ${EndIf}
    ; A path that can't be read gives -1, which counts as a link.
    System::Call 'kernel32::GetFileAttributesW(w R2) i .r0'
    IntOp $0 $0 & 0x400
    ${If} $0 <> 0
      StrCpy $R1 2
      ${Break}
    ${EndIf}
    ; SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION
    System::Call 'advapi32::GetNamedSecurityInfoW(w R2, i 1, i 5, *p .r1, p 0, *p .r2, p 0, *p .r3) i .r0'
    ${If} $0 <> 0
      StrCpy $R1 0
      ${Break}
    ${EndIf}
    !insertmacro DLMP_TRUSTED_SID $1 $R5
    ${If} $R5 = 0
    ${OrIf} $2 = 0
      StrCpy $R1 0
    ${Else}
      ; ACL: revision, padding, size, AceCount.
      System::Call '*$2(&i1, &i1, &i2, &i2 .R6)'
      StrCpy $R7 0
      ${While} $R7 < $R6
        System::Call 'advapi32::GetAce(p r2, i R7, *p .R8) i .r0'
        ${If} $0 = 0
          StrCpy $R1 0
          ${Break}
        ${EndIf}
        ; ACE: type, flags, size, mask; the SID of an allow ACE follows.
        System::Call '*$R8(&i1 .R9, &i1 .r4, &i2, i .r5)'
        IntOp $4 $4 & 8
        IntOp $5 $5 & $R4
        ; Not a deny ACE, and not one only what is made in the folder inherits.
        ${If} $R9 <> 1
        ${AndIf} $4 = 0
          ${If} $R9 <> 0
            StrCpy $R1 0
            ${Break}
          ${EndIf}
          ${If} $5 <> 0
            System::Int64Op $R8 + 8
            Pop $6
            !insertmacro DLMP_TRUSTED_SID $6 $R5
            ${If} $R5 = 0
              StrCpy $R1 0
              ${Break}
            ${EndIf}
          ${EndIf}
        ${EndIf}
        IntOp $R7 $R7 + 1
      ${EndWhile}
    ${EndIf}
    System::Call 'kernel32::LocalFree(p r3)'
  ${Loop}
  ${If} $R1 = 2
    MessageBox MB_ICONSTOP "$R0 is a link. Choose a folder with no link in or on the way to it." /SD IDOK
    Abort
  ${ElseIf} $R1 = 0
    MessageBox MB_ICONSTOP "Another Windows account may rename or replace $INSTDIR through the permissions of $R0. Choose a folder that only your account and administrators may change, such as the default one." /SD IDOK
    Abort
  ${EndIf}

  StrCpy $5 0
  System::Call 'advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(w "O:$7D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;$7)", i 1, *p .r1, p 0) i .r0'
  ${If} $0 <> 0
    !insertmacro DLMP_HOLDS_ANY "$INSTDIR" $2
    ${If} $2 = 0
      ; Out of the folder first: the current directory of a process can't be removed.
      SetOutPath "$TEMP"
      ClearErrors
      RMDir "$INSTDIR"
      ${If} ${Errors}
        StrCpy $0 0
      ${Else}
        ; SECURITY_ATTRIBUTES: its size, the descriptor, not inherited by child processes.
        !if ${NSIS_PTR_SIZE} > 4
          System::Call '*(i 24, p r1, i 0) p .r2'
        !else
          System::Call '*(i 12, p r1, i 0) p .r2'
        !endif
        System::Call 'kernel32::CreateDirectoryW(w "$INSTDIR", p r2) i .r0'
        System::Free $2
      ${EndIf}
      SetOutPath "$INSTDIR"
      ${If} $0 = 0
        System::Call 'kernel32::LocalFree(p r1)'
        MessageBox MB_ICONSTOP "$INSTDIR changed while the setup was preparing it. Run the setup again." /SD IDOK
        Abort
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} $0 <> 0
    ; The DACL first: an owner may always change it, and the new one lets this account take the ownership.
    System::Call 'advapi32::SetFileSecurityW(w "$INSTDIR", i 4, p r1) i .r0'
    ${If} $0 <> 0
      System::Call 'advapi32::SetFileSecurityW(w "$INSTDIR", i 1, p r1) i .r0'
      ${IfThen} $0 <> 0 ${|} StrCpy $5 1 ${|}
    ${EndIf}
    System::Call 'kernel32::LocalFree(p r1)'
  ${EndIf}
  ${If} $5 <> 1
    MessageBox MB_ICONSTOP "The permissions of $INSTDIR can't be set so that only your Windows account may change it. Choose another folder." /SD IDOK
    Abort
  ${EndIf}

  ; From here on a failure, an Abort here too, ends in .onInstFailed, which puts the backups back.
  StrCpy $DlmpLauncher "$INSTDIR\${MAINBINARYNAME}.exe"
  StrCpy $DlmpMovedAside 1
  !insertmacro DLMP_SET_ASIDE "$INSTDIR\uninstall.exe"
  !insertmacro DLMP_SET_ASIDE "$DlmpLauncher"
!macroend

; A failed WriteUninstaller does not stop the template: the backups go only once both new files are there.
!macro NSIS_HOOK_POSTINSTALL
  ${If} ${FileExists} "$DlmpLauncher"
  ${AndIf} ${FileExists} "$INSTDIR\uninstall.exe"
    StrCpy $DlmpMovedAside 0
    ; A backup left here would count as one at the next setup, so a file an antivirus holds for a moment is tried again.
    StrCpy $5 0
    ${Do}
      Delete "$INSTDIR\uninstall.exe.old"
      Delete "$DlmpLauncher.old"
      ${IfNot} ${FileExists} "$INSTDIR\uninstall.exe.old"
      ${AndIfNot} ${FileExists} "$DlmpLauncher.old"
        ${Break}
      ${EndIf}
      Sleep 500
      IntOp $5 $5 + 1
    ${LoopUntil} $5 >= 10
  ${Else}
    MessageBox MB_ICONSTOP "Setup couldn't write the new files to $INSTDIR. Your previous version is still installed." /SD IDOK
    Abort
  ${EndIf}
!macroend

; A setup that fails after the launcher and its uninstaller were set aside puts the backups back over what it copied.
Function .onInstFailed
  ${If} $DlmpMovedAside = 1
    !insertmacro DLMP_PUT_BACK "$INSTDIR\uninstall.exe"
    !insertmacro DLMP_PUT_BACK "$DlmpLauncher"
  ${EndIf}
FunctionEnd

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    SetShellVarContext current
    ${If} ${FileExists} "$INSTDIR\client\.darqlinemp"
      RMDir /r "$INSTDIR\client"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\Cache\files\.darqlinemp"
      RMDir /r "$INSTDIR\Cache\files"
    ${EndIf}
    RMDir "$INSTDIR\Cache"
    RMDir "$INSTDIR"
    RMDir /r "$LOCALAPPDATA\${PRODUCTNAME}\client"
    RMDir /r "$LOCALAPPDATA\${PRODUCTNAME}\Cache\files"
    ${If} $DeleteAppDataCheckboxState = 1
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\launcher.json"
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\servers.json"
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\passwords.json"
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\credentials.json"
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\server-list.json"
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\server-list.json.minisig"
      RMDir /r "$LOCALAPPDATA\${PRODUCTNAME}\Logs"
      RMDir /r "$LOCALAPPDATA\${PRODUCTNAME}\Cache"
    ${EndIf}
    RMDir "$LOCALAPPDATA\${PRODUCTNAME}\Cache"
    RMDir "$LOCALAPPDATA\${PRODUCTNAME}"
  ${EndIf}
!macroend
