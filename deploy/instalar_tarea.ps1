# Registra la tarea programada "NotyBot": arranca al iniciar sesión, oculta
# (vía VBS), una sola instancia y reinicio automático si el proceso se cae.
# Ejecutar con PowerShell desde la carpeta donde están notybot.exe,
# config.toml y notybot.vbs, con el usuario que tiene acceso a la red.
$ErrorActionPreference = 'Stop'
$vbs = Join-Path $PSScriptRoot 'notybot.vbs'
foreach ($f in 'notybot.exe', 'config.toml', 'notybot.vbs') {
    if (-not (Test-Path (Join-Path $PSScriptRoot $f))) { throw "Falta $f en $PSScriptRoot" }
}

$action   = New-ScheduledTaskAction -Execute 'wscript.exe' -Argument "`"$vbs`"" -WorkingDirectory $PSScriptRoot
$trigger  = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
$settings = New-ScheduledTaskSettingsSet `
    -MultipleInstances IgnoreNew `
    -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries

Register-ScheduledTask -TaskName 'NotyBot' -Action $action -Trigger $trigger `
    -Settings $settings -Description 'Avisos de archivos nuevos por Telegram' -Force | Out-Null
Write-Host 'Tarea NotyBot registrada. Para arrancarla ya: Start-ScheduledTask NotyBot'
