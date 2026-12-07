[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$text = [Environment]::GetEnvironmentVariable('QINGDOCK_INPUT')
if (-not $text) { 'No input provided.'; exit 0 }
"Characters: $($text.Length)"
'Input:'
$text
