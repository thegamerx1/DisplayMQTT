param([string]$TaskName = 'DisplayMQTT')
$ErrorActionPreference = 'Stop'
# Unregister future startup. Stop the running console with Ctrl+C for a graceful
# MQTT shutdown; forcibly stopping a task relies on the retained Last Will.
Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
Write-Host "Removed scheduled task '$TaskName'. Configuration and monitor history were preserved."

