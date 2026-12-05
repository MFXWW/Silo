' Silo launcher - double click to start (no console window)
Option Explicit

Dim fso, sh, dir, exe

Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")

dir = fso.GetParentFolderName(WScript.ScriptFullName)

' 便携版：exe 与本脚本同级；开发版：src-tauri\target\release
exe = dir & "\Silo.exe"
If Not fso.FileExists(exe) Then exe = dir & "\silo.exe"
If Not fso.FileExists(exe) Then exe = dir & "\src-tauri\target\release\silo.exe"

If Not fso.FileExists(exe) Then
  MsgBox "Silo.exe not found." & vbCrLf & vbCrLf & _
         "Build it first:  build.bat" & vbCrLf & _
         "or run:  npm run dev", _
         48, "Silo"
  WScript.Quit 1
End If

sh.CurrentDirectory = dir
sh.Run """" & exe & """", 0, False
