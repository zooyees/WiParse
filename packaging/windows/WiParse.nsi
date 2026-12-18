Unicode true
ManifestDPIAware true
RequestExecutionLevel user
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"
!include "WinVer.nsh"
!include "nsDialogs.nsh"
!define WORK "..\..\target\setup-128-scope"
!define REG "Software\Microsoft\Windows\CurrentVersion\Uninstall\WiParse.Desktop"
!define MUI_ICON "${WORK}\WiParse.ico"
!define MUI_UNICON "${WORK}\WiParse.ico"
!define MUI_ABORTWARNING
Name "WiParse 1.2.8"
OutFile "${WORK}\WiParse-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\WiParse"
BrandingText "WiParse    /    1.2.8    /    x64    /    Setup 1.2.8 R4"
VIProductVersion "1.2.8.4"
VIAddVersionKey "ProductName" "WiParse"
VIAddVersionKey "ProductVersion" "1.2.8"
VIAddVersionKey "FileVersion" "1.2.8.4"
VIAddVersionKey "FileDescription" "WiParse Windows x64 安装程序"
VIAddVersionKey "LegalCopyright" "WiParse"
SetCompressor zlib
CRCCheck force
ShowInstDetails show
ShowUninstDetails show
Var Mode
Var Lab
Var Deskt
Var OptRead
Var OptFull
Var Agents
Var Codex
Var Claude
Var VSCode
Var Cursor
Var OptCodex
Var OptClaude
Var OptVSCode
Var OptCursor
Var OptDesk
Var Result
Var Existing
Var Action
Var Purpose
Var Note
Var Upgrade
Var RemoveOnly
Var MoveInstall
Var Choice
Var Current
Var Forget
Var Dialog
!define MUI_WELCOMEPAGE_TITLE "安装 WiParse 1.2.8"
!define MUI_WELCOMEPAGE_TEXT "为当前用户安装 Windows x64 版 WiParse。$\r$\n$\r$\n包含桌面程序、CLI、自动化服务、9 个测试插件、MCP 和离线运行库。$\r$\n$\r$\n如已安装，可在下一步维护或卸载。请先保存工作并结束测试，安装器可协助关闭占用程序。若需要安装 VC++ 运行库，Windows 会请求管理员授权。$\r$\n$\r$\n请使用独立的安装目录，勿覆盖便携版。"
!insertmacro MUI_PAGE_WELCOME
Page custom Maintenance MaintenanceLeave
!define MUI_PAGE_CUSTOMFUNCTION_PRE DirectoryPre
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE DirectoryLeave
!insertmacro MUI_PAGE_DIRECTORY
Page custom Options SaveOptions
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION StartApp
!define MUI_FINISHPAGE_RUN_TEXT "启动 WiParse、MCP 和本地自动化服务"
!define MUI_FINISHPAGE_TEXT "主程序、插件和 MCP 已完成部署。$\r$\n$\r$\n在开始菜单的“Agent 接入示例”中查看本机配置。远程连接、仪器驱动与账号授权请参阅“安装与维护”。"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

!macro InitEnvironment Prefix
    SetRegView 64
    SetShellVarContext current
    StrCpy $Lab 0
    ${${Prefix}GetParameters} $R0
    ClearErrors
    ${${Prefix}GetOptions} $R0 "/ISOLATED" $R1
    ${IfNot} ${Errors}
        StrCpy $Lab 1
    ${EndIf}
    ClearErrors
    StrCpy $2 "Local\WiParse.Desktop.Setup.127"
    ${If} $Lab == 1
        StrCpy $2 "Local\WiParse.Desktop.Setup.127.Lab"
    ${EndIf}
acquire:
    System::Call 'kernel32::CreateMutexW(p 0,i 0,w r2) p .r0 ?e'
    Pop $1
    ${If} $1 = 183
    ${OrIf} $0 = 0
        System::Call 'kernel32::CloseHandle(p r0)'
        MessageBox MB_ICONEXCLAMATION|MB_RETRYCANCEL "安装或卸载窗口已打开。请先完成或关闭旧窗口（包括停在报错页的窗口），再点“重试”。请勿强行结束正在写入文件的安装程序。" /SD IDCANCEL IDRETRY acquire
        SetErrorLevel 5
        Abort
    ${EndIf}
!macroend
Function .onInit
    ${IfNot} ${RunningX64}
    ${OrIfNot} ${AtLeastWin10}
        MessageBox MB_ICONSTOP|MB_OK "需要 Windows 10 或更高版本的 64 位系统。" /SD IDOK
        SetErrorLevel 2
        Abort
    ${EndIf}
    !insertmacro InitEnvironment ""
    StrCpy $Existing ""
    StrCpy $Choice upgrade
    StrCpy $Agents 0000
    StrCpy $Deskt 1
    StrCpy $Mode readonly
    StrCpy $Codex 0
    StrCpy $Claude 0
    StrCpy $VSCode 0
    StrCpy $Cursor 0
    ${If} $Lab == 0
        ReadRegStr $Existing HKCU "${REG}" "InstallLocation"
    ${Else}
        ClearErrors
        FileOpen $3 "$TEMP\lab-location.txt" r
        ${IfNot} ${Errors}
            FileReadUTF16LE $3 $Existing
            FileClose $3
        ${EndIf}
    ${EndIf}
    ${If} $Existing != ""
        ${IfNot} ${Silent}
            StrCpy $INSTDIR $Existing
        ${ElseIf} $INSTDIR == "$LOCALAPPDATA\Programs\WiParse"
            StrCpy $INSTDIR $Existing
        ${EndIf}
    ${EndIf}
    ; Support old unattended commands only. No client gets privileged UI placement.
    ClearErrors
    ${GetOptions} $R0 "/CURSOR=" $R1
    ${IfNot} ${Errors}
        ${If} $R1 == "full"
        ${OrIf} $R1 == "readonly"
            StrCpy $Mode $R1
            StrCpy $Cursor 1
        ${ElseIf} $R1 != "skip"
            SetErrorLevel 2
            Abort
        ${EndIf}
    ${EndIf}
    ClearErrors
    ${GetOptions} $R0 "/AGENTS=" $R1
    ${IfNot} ${Errors}
        StrCpy $Cursor 0
        StrCpy $Mode readonly
        StrCpy $R2 ""
        StrCpy $R3 0
        readNext:
        StrCpy $R4 $R1 1 $R3
        IntOp $R3 $R3 + 1
        ${If} $R4 == ","
        ${OrIf} $R4 == ""
            ${If} $R2 == "codex"
                StrCpy $Codex 1
            ${ElseIf} $R2 == "claude"
                StrCpy $Claude 1
            ${ElseIf} $R2 == "vscode"
                StrCpy $VSCode 1
            ${ElseIf} $R2 == "cursor"
                StrCpy $Cursor 1
            ${Else}
                SetErrorLevel 2
                Abort
            ${EndIf}
            StrCpy $R2 ""
        ${Else}
            StrCpy $R2 "$R2$R4"
        ${EndIf}
        StrCmp $R4 "" +2
        Goto readNext
    ${EndIf}
    ClearErrors
    ${GetOptions} $R0 "/ACCESS=" $R1
    ${IfNot} ${Errors}
        ${If} $R1 == "full"
        ${OrIf} $R1 == "readonly"
            StrCpy $Mode $R1
        ${Else}
            SetErrorLevel 2
            Abort
        ${EndIf}
    ${EndIf}
    ClearErrors
    ${GetOptions} $R0 "/NODESKTOP" $R1
    ${IfNot} ${Errors}
        StrCpy $Deskt 0
    ${EndIf}
    ClearErrors
FunctionEnd

Function un.onInit
    !insertmacro InitEnvironment "un."
FunctionEnd
Function Options
    !insertmacro MUI_HEADER_TEXT "Agent 与启动选项" "启动 WiParse 时自动启动本机 MCP 服务。"
    nsDialogs::Create 1018
    Pop $0
    ${NSD_CreateCheckBox} 0 0 100% 13u "创建桌面快捷方式"
    Pop $OptDesk
    ${NSD_CreateGroupBox} 0 20u 100% 55u "自动配置 Agent  ·  可多选"
    Pop $0
    ${NSD_CreateCheckBox} 10u 34u 42% 13u "Codex"
    Pop $OptCodex
    ${NSD_CreateCheckBox} 50% 34u 45% 13u "Claude Code"
    Pop $OptClaude
    ${NSD_CreateCheckBox} 10u 53u 42% 13u "VS Code"
    Pop $OptVSCode
    ${NSD_CreateCheckBox} 50% 53u 45% 13u "Cursor"
    Pop $OptCursor
    ${NSD_CreateRadioButton} 0 81u 100% 13u "只读分析（推荐）"
    Pop $OptRead
    ${NSD_CreateRadioButton} 0 98u 100% 13u "完整操作，含界面修改、测试与设备控制"
    Pop $OptFull
    ${NSD_CreateLabel} 0 118u 100% 29u "仅合并选中客户端的用户配置并备份原文件。未选项保持原状。只读模式也可读取日志及报告，请仅授权可信客户端。"
    Pop $0
    ${NSD_SetState} $OptDesk $Deskt
    ${NSD_SetState} $OptCodex $Codex
    ${NSD_SetState} $OptClaude $Claude
    ${NSD_SetState} $OptVSCode $VSCode
    ${NSD_SetState} $OptCursor $Cursor
    ${If} $Mode == full
        ${NSD_Check} $OptFull
    ${Else}
        ${NSD_Check} $OptRead
    ${EndIf}
    nsDialogs::Show
FunctionEnd
Function SaveOptions
    ${NSD_GetState} $OptDesk $Deskt
    ${NSD_GetState} $OptCodex $Codex
    ${NSD_GetState} $OptClaude $Claude
    ${NSD_GetState} $OptVSCode $VSCode
    ${NSD_GetState} $OptCursor $Cursor
    StrCpy $Mode readonly
    ${NSD_GetState} $OptFull $0
    ${If} $0 == 1
        StrCpy $Mode full
    ${EndIf}
FunctionEnd
Function StartApp
    SetOutPath "$INSTDIR"
    Exec '"$INSTDIR\WiParse.exe"'
FunctionEnd

!macro ExtractHelpers
    InitPluginsDir
    SetOutPath "$PLUGINSDIR"
    SetOverwrite on
    File "deploy.ps1"
    File "maintenance.ps1"
    File "legacy-hashes.json"
    File "setup-mcp.cjs"
    File "agent-config.cjs"
    File "${WORK}\check-codex.exe"
    File "${WORK}\files.json"
!macroend


!macro MaintenanceFunctions Prefix
Function ${Prefix}RunAction
    Delete "$PLUGINSDIR\status.txt"
    nsExec::Exec '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\deploy.ps1" -Action $Action -Purpose $Purpose -Root "$INSTDIR" -Lab $Lab -Mode $Mode -Agents $Agents -Desktop $Deskt'
    Pop $Result
    StrCpy $Note ""
    ClearErrors
    FileOpen $3 "$PLUGINSDIR\status.txt" r
    ${IfNot} ${Errors}
        FileReadUTF16LE $3 $Note
        FileClose $3
        DetailPrint "$Note"
    ${EndIf}
    ClearErrors
    ${If} $Note == ""
    ${AndIf} $Result != 0
        StrCpy $Note "安装助手未完成（$Result）。请检查 Windows PowerShell 5.1、系统脚本策略、临时目录和可用磁盘空间。"
    ${EndIf}
FunctionEnd

Function ${Prefix}Resolve
    StrCpy $Action inspect
check:
    Call ${Prefix}RunAction
    StrCmp $Result 0 done
    IfSilent done
    StrCmp $Result 20 occupied
    StrCmp $Result 21 force
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$Note$\r$\n$\r$\n处理后选择“重试”，或取消本次操作。日志位于 $TEMP\WiParse-Setup.log" IDRETRY again
    Return
occupied:
    MessageBox MB_YESNOCANCEL|MB_ICONQUESTION|MB_DEFBUTTON2 "$Note$\r$\n$\r$\n是  ·  请求关闭窗口并停止空闲服务$\r$\n否  ·  我已手动关闭，重新检测$\r$\n取消  ·  保留运行状态，返回" IDYES request IDNO again
    Return
request:
    StrCpy $Action close
    Goto check
force:
    MessageBox MB_YESNOCANCEL|MB_ICONEXCLAMATION|MB_DEFBUTTON3 "$Note$\r$\n$\r$\n强制结束可能丢失未保存数据、中断采集或测试。仅结束所列目录内的主程序、CLI 和内置 Node。不会强杀自动化服务。$\r$\n$\r$\n是  ·  确认强制结束$\r$\n否  ·  仅重新检测$\r$\n取消  ·  返回" IDYES terminate IDNO again
    Return
terminate:
    StrCpy $Action force
    Goto check
again:
    StrCpy $Action inspect
    Goto check
done:
FunctionEnd

Function ${Prefix}Execute
run:
    StrCpy $Action $Purpose
    Call ${Prefix}RunAction
    StrCmp $Result 0 success
    StrCmp $Result 42 reboot
    StrCmp $Result 20 occupied
    MessageBox MB_RETRYCANCEL|MB_ICONSTOP "$Note$\r$\n$\r$\n请检查安装详情。修正后可重试。日志位于 $TEMP\WiParse-Setup.log" /SD IDCANCEL IDRETRY run
    Return
occupied:
    IfSilent failed
    Call ${Prefix}Resolve
    StrCmp $Result 0 run
failed:
    Return
reboot:
    MessageBox MB_ICONEXCLAMATION|MB_OK "VC++ 运行库需要重启。请重启电脑后再次运行安装程序。" /SD IDOK
    StrCpy $Result 3010
    Return
success:
    ${If} $Note != ""
        MessageBox MB_ICONINFORMATION|MB_OK "$Note" /SD IDOK
    ${EndIf}
FunctionEnd
!macroend
!insertmacro MaintenanceFunctions ""
!insertmacro MaintenanceFunctions "un."

Function Maintenance
    StrCmp $Existing "" 0 +2
    Abort
    !insertmacro MUI_HEADER_TEXT "维护 WiParse" "已找到当前用户安装的 WiParse。请选择处理方式。"
    nsDialogs::Create 1018
    Pop $Dialog
    ${NSD_CreateLabel} 0 0 100% 10u "当前安装位置"
    Pop $0
    ${NSD_CreateText} 0 13u 100% 14u "$Existing"
    Pop $Current
    SendMessage $Current ${EM_SETREADONLY} 1 0
    ${NSD_CreateRadioButton} 0 34u 100% 14u "原位升级或修复（推荐）"
    Pop $Upgrade
    ${NSD_CreateRadioButton} 0 53u 100% 14u "卸载旧版，再选择新的安装目录"
    Pop $MoveInstall
    ${NSD_CreateRadioButton} 0 72u 100% 14u "仅卸载 WiParse"
    Pop $RemoveOnly
    ${NSD_CreateLabel} 0 92u 100% 29u "升级保留本地配置。卸载会清理受管程序和注册，保留项目、日志与改动过的文件。更换目录不会自动迁移这些数据。"
    Pop $0
    ${NSD_CreateButton} 0 127u 33% 15u "打开原目录"
    Pop $0
    ${NSD_OnClick} $0 ShowFolder
    ${NSD_CreateButton} 35% 127u 29% 15u "查看日志"
    Pop $0
    ${NSD_OnClick} $0 ShowLog
    IfFileExists "$Existing\.wiparse-setup.json" registered
    ${NSD_CreateButton} 66% 127u 34% 15u "清理失效登记"
    Pop $Forget
    ${NSD_OnClick} $Forget ForgetLocation
registered:
    ${NSD_Check} $Upgrade
    nsDialogs::Show
FunctionEnd
Function ShowLog
    Pop $0
    IfFileExists "$TEMP\WiParse-Setup.log" 0 +3
    ExecShell "open" "$TEMP\WiParse-Setup.log"
    Return
    MessageBox MB_OK "尚无安装日志。"
FunctionEnd
Function ShowFolder
    Pop $0
    ExecShell "open" "$Existing"
FunctionEnd
Function ForgetLocation
    Pop $0
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "仅在旧目录已删除或为空时清理卸载登记，不会删除文件。是否继续？" IDNO done
    StrCpy $INSTDIR $Existing
    !insertmacro ExtractHelpers
    StrCpy $Purpose install
    StrCpy $Action forget
    Call RunAction
    ${If} $Result == 0
        StrCpy $Existing ""
        StrCpy $INSTDIR "$LOCALAPPDATA\Programs\WiParse"
        MessageBox MB_OK "失效登记已清理。点击下一步选择新安装目录。"
        EnableWindow $Forget 0
        EnableWindow $Upgrade 0
        EnableWindow $RemoveOnly 0
        EnableWindow $MoveInstall 0
    ${Else}
        MessageBox MB_OK|MB_ICONEXCLAMATION "$Note"
    ${EndIf}
done:
FunctionEnd
Function MaintenanceLeave
    StrCmp $Existing "" done
    StrCpy $INSTDIR $Existing
    ${NSD_GetState} $Upgrade $0
    ${If} $0 == 1
        StrCpy $Choice upgrade
        !insertmacro ExtractHelpers
        StrCpy $Purpose install
        Call Resolve
        StrCmp $Result 0 0 cancel
        Return
    ${EndIf}
    ${NSD_GetState} $MoveInstall $0
    ${If} $0 == 1
        StrCpy $Choice change
        MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "将先卸载旧程序，再选择新位置。工程和修改过的文件保留在原目录。即使取消后续安装，旧程序也已卸载。继续吗？$\r$\n$Existing" IDNO cancel
    ${Else}
        StrCpy $Choice remove
        MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "确认卸载以下位置的 WiParse？$\r$\n$Existing$\r$\n用户工程和修改过的文件会保留。" IDNO cancel
    ${EndIf}
    !insertmacro ExtractHelpers
    StrCpy $Purpose remove
    Call Resolve
    StrCmp $Result 0 0 cancel
    GetDlgItem $0 $HWNDPARENT 1
    EnableWindow $0 0
    ${NSD_SetText} $0 "正在卸载…"
    Call Execute
    GetDlgItem $0 $HWNDPARENT 1
    EnableWindow $0 1
    ${NSD_SetText} $0 "下一步(&N) >"
    StrCmp $Result 0 0 cancel
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    StrCpy $Existing ""
    ${If} $Choice == remove
        MessageBox MB_OK|MB_ICONINFORMATION "WiParse 已卸载。"
        SetErrorLevel 0
        Quit
    ${EndIf}
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\WiParse"
    Goto done
cancel:
    Abort
done:
FunctionEnd
Function DirectoryPre
    ${If} $Existing != ""
        StrCpy $INSTDIR $Existing
        Abort
    ${EndIf}
FunctionEnd
Function DirectoryLeave
    !insertmacro ExtractHelpers
    StrCpy $Purpose install
    Call Resolve
    ${If} $Result != 0
        Abort
    ${EndIf}
FunctionEnd
!macro RequireSuccess
    ${If} $Result != 0
        SetErrorLevel $Result
        Abort
    ${EndIf}
!macroend

Section "WiParse" SEC
    StrCpy $Agents "$Codex$Claude$VSCode$Cursor"
    AddSize 320000
    !insertmacro ExtractHelpers
    StrCpy $Purpose install
    Call Resolve
    !insertmacro RequireSuccess
    File "WiParse-Launch.ps1"
    File "mcp-agent.cjs"
    File "mcp-host.cjs"
    File "${WORK}\WiParse.exe"
    File "${WORK}\payload.sha256"
    File "安装与维护.txt"
    WriteUninstaller "$PLUGINSDIR\Uninstall.exe"
    DetailPrint "正在提取完整离线部署包…"
    SetCompress off
    File "/oname=payload.zip" "${WORK}\payload.zip"
    SetCompress auto
    DetailPrint "正在校验组件、检查运行库并部署插件和 MCP…"
    Call Execute
    !insertmacro RequireSuccess
SectionEnd
Section "Uninstall"
    StrCpy $Agents 0000
    StrCpy $Mode skip
    StrCpy $Deskt 0
    !insertmacro ExtractHelpers
    StrCpy $Purpose remove
    Call un.Resolve
    !insertmacro RequireSuccess
    Call un.Execute
    !insertmacro RequireSuccess
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
SectionEnd
