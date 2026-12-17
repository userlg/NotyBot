' Lanza NotyBot sin ventana. Espera a que termine para que el Programador
' de tareas vea si se cayó y lo reinicie.
Option Explicit
Dim sh, fso, dir, rc
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
dir = fso.GetParentFolderName(WScript.ScriptFullName)
sh.CurrentDirectory = dir
rc = sh.Run("""" & dir & "\notybot.exe"" """ & dir & "\config.toml""", 0, True)
WScript.Quit rc
