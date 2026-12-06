<#
.SYNOPSIS
    A tiny stand-in for Home Assistant's WebSocket API, for screenshots only.

.DESCRIPTION
    Listens on http://localhost:18123/api/websocket, accepts any token and answers the requests
    the plugin makes (entity registry, get_states, subscribe_events, call_service) with three
    made-up lights. Not a test double for anything else. Stop it by ending the process.
#>
[CmdletBinding()]
param([int] $Port = 18123)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$states = @(
    @{ entity_id = 'light.example_desk'; state = 'on'; attributes = @{ friendly_name = 'Desk lamp'; supported_color_modes = @('rgb'); color_mode = 'rgb'; rgb_color = @(255, 120, 40); brightness = 200 } }
    @{ entity_id = 'light.example_shelf'; state = 'on'; attributes = @{ friendly_name = 'Shelf strip'; supported_color_modes = @('rgb'); color_mode = 'rgb'; rgb_color = @(60, 140, 255); brightness = 255 } }
    @{ entity_id = 'light.example_hall'; state = 'off'; attributes = @{ friendly_name = 'Hall light'; supported_color_modes = @('hs'); color_mode = $null } }
)
$registry = @(
    @{ entity_id = 'light.example_desk'; platform = 'hue' }
    @{ entity_id = 'light.example_shelf'; platform = 'esphome' }
    @{ entity_id = 'light.example_hall'; platform = 'zha' }
)

$listener = New-Object Net.HttpListener
$listener.Prefixes.Add("http://localhost:$Port/")
$listener.Start()

function Send-Json($ws, $obj) {
    $bytes = [Text.Encoding]::UTF8.GetBytes(($obj | ConvertTo-Json -Depth 8 -Compress))
    $ws.SendAsync([ArraySegment[byte]]::new($bytes), 'Text', $true, [Threading.CancellationToken]::None).Wait()
}

while ($listener.IsListening) {
    $ctx = $listener.GetContext()
    if (-not $ctx.Request.IsWebSocketRequest) { $ctx.Response.StatusCode = 404; $ctx.Response.Close(); continue }
    $ws = $ctx.AcceptWebSocketAsync([NullString]::Value).Result.WebSocket
    Send-Json $ws @{ type = 'auth_required'; ha_version = '2026.12.0' }
    $buf = New-Object byte[] 65536
    try {
        while ($ws.State -eq 'Open') {
            $text = ''
            do {
                $r = $ws.ReceiveAsync([ArraySegment[byte]]::new($buf), [Threading.CancellationToken]::None).Result
                if ($r.MessageType -eq 'Close') { break }
                $text += [Text.Encoding]::UTF8.GetString($buf, 0, $r.Count)
            } while (-not $r.EndOfMessage)
            if (-not $text) { break }
            $msg = $text | ConvertFrom-Json
            switch ($msg.type) {
                'auth' { Send-Json $ws @{ type = 'auth_ok'; ha_version = '2026.12.0' } }
                'config/entity_registry/list' { Send-Json $ws @{ id = $msg.id; type = 'result'; success = $true; result = $registry } }
                'get_states' { Send-Json $ws @{ id = $msg.id; type = 'result'; success = $true; result = $states } }
                'ping' { Send-Json $ws @{ id = $msg.id; type = 'pong' } }
                default { if ($msg.PSObject.Properties['id']) { Send-Json $ws @{ id = $msg.id; type = 'result'; success = $true; result = $null } } }
            }
        }
    }
    catch { Write-Verbose $_ }
}
