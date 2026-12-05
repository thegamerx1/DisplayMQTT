param(
    [string]$ExePath = (Join-Path $PSScriptRoot '..\DisplayMQTT.exe'),
    [string]$ConfigPath = (Join-Path $env:LOCALAPPDATA 'displaymqtt\config.json'),
    [string]$TaskName = 'DisplayMQTT'
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $ExePath).Path
$config = [IO.Path]::GetFullPath($ConfigPath)
if ($config.Contains('"')) { throw 'ConfigPath contains an invalid quote.' }
& $exe --config $config --init
if ($LASTEXITCODE -ne 0) { throw 'DisplayMQTT configuration validation failed.' }
$user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$action = New-ScheduledTaskAction -Execute $exe -Argument ('--config "{0}"' -f $config) -WorkingDirectory (Split-Path $exe)
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit ([TimeSpan]::Zero) -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
$task = New-ScheduledTask -Action $action -Trigger $trigger -Principal $principal -Settings $settings
Register-ScheduledTask -TaskName $TaskName -InputObject $task -Force | Out-Null
Write-Host "Installed '$TaskName' for logon by $user. Executable: $exe"
Write-Host 'The task runs in your Windows session. Start it with Start-ScheduledTask if desired.'

