[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
"Computer: $env:COMPUTERNAME"
"Time: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
"PowerShell: $($PSVersionTable.PSVersion)"
Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 5 ProcessName, @{n='RAM MiB';e={[math]::Round($_.WorkingSet64 / 1MB)}} | Format-Table -AutoSize
