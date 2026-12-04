' Silo launcher - double click to start (no console window)
Option Explicit

Dim fso, sh, dir, exe, args

Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")

dir = fso.GetParentFolderName(WScript.ScriptFullName)
exe = dir & "\node_modules\electron\dist\electron.exe"

If Not fso.FileExists(exe) Then
  MsgBox "Electron runtime not found." & vbCrLf & vbCrLf & _
         "Please run install-dependencies.bat first.", _
         48, "Silo"
  WScript.Quit 1
End If

sh.CurrentDirectory = dir
args = """" & exe & """ """ & dir & """"
sh.Run args, 0, False
