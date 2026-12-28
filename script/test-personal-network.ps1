#Requires -Version 7.0
[CmdletBinding()]
param(
    [string] $Base = 'origin/dev',
    [switch] $Offline,
    [switch] $Full,
    [switch] $Long
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$common = @('test', '--locked', '--no-fail-fast')
if ($Offline) { $common += '--offline' }

function Invoke-NetworkTestGroup {
    param([string[]] $Arguments)
    & cargo @common @Arguments
    if ($LASTEXITCODE -ne 0) { throw "Cargo test failed for $($Arguments -join ' ')" }
}

function Invoke-SelectedIgnoredTests {
    param([string[]] $BuildArguments, [hashtable] $Cases)
    $targets = @(
        & cargo @common @BuildArguments --no-run --message-format=json |
            Where-Object { $_ -match '"executable":"[^"]+' } |
            ForEach-Object { ConvertFrom-Json -InputObject $_ } |
            Where-Object { $_.profile.test -and $Cases.ContainsKey($_.target.name) } |
            ForEach-Object {
                [PSCustomObject]@{ Binary = $_.executable; Test = $Cases[$_.target.name] }
            }
    )
    if ($LASTEXITCODE -ne 0 -or $targets.Count -ne $Cases.Count -or
        @($targets.Test | Sort-Object -Unique).Count -ne $Cases.Count) {
        throw 'Cargo did not produce all expected test binaries.'
    }
    $results = $targets | ForEach-Object -Parallel {
        $test = $_.Test
        $program = $_.Binary
        # Benign native warnings otherwise abort the parent runspace before we can check the exit code.
        $output = @(& $program --ignored --exact $test 2>&1 | ForEach-Object { $_.ToString() })
        [PSCustomObject]@{ Test = $test; Code = $LASTEXITCODE; Output = $output }
    } -ThrottleLimit 3
    if (@($results).Count -ne $Cases.Count) { throw 'A test process failed to report.' }
    foreach ($result in $results) {
        $result.Output
        if ($result.Code -ne 0 -or -not ($result.Output -match 'test result: ok\. 1 passed')) {
            throw "Test failed or was missing for $($result.Test)"
        }
    }
}

Push-Location -LiteralPath $root
try {
    & ./script/check-personal-network-size.ps1 -Base $Base
    $changed = @(git -c core.safecrlf=false diff --name-only --diff-filter=AM $Base -- '*.rs')
    if ($LASTEXITCODE -ne 0) { throw 'Cannot list modified Rust files.' }
    $added = @(git ls-files --others --exclude-standard -- '*.rs')
    if ($LASTEXITCODE -ne 0) { throw 'Cannot list new Rust files.' }
    $files = $changed + $added
    # The full set of changed paths can exceed the Windows command-line limit.
    for ($start = 0; $start -lt $files.Count; $start += 40) {
        $last = [Math]::Min($start + 39, $files.Count - 1)
        $batch = $files[$start..$last]
        & rustfmt --edition 2024 --config skip_children=true --check @batch
        if ($LASTEXITCODE -ne 0) { throw 'Rust formatting check failed.' }
    }
    & git -c core.safecrlf=false diff --check $Base --
    if ($LASTEXITCODE -ne 0) { throw 'Git whitespace check failed.' }

    $core = @(
        '-p', 'personal_backup', '-p', 'personal_network', '-p', 'personal_network_ui',
        '-p', 'personal_power', '-p', 'personal_project', '-p', 'personal_transport',
        '-p', 'sqlez', '--lib'
    )
    Invoke-NetworkTestGroup ($core + @('--', '--include-ignored', '--skip', 'fifteen_minutes'))

    if ($Full) {
        $suites = @(
            '-p', 'acp_thread', '-p', 'agent', '-p', 'agent_ui', '-p', 'left_menu',
            '-p', 'second_brain', '-p', 'second_brain_ui', '-p', 'settings_ui',
            '-p', 'title_bar', '-p', 'workspace', '-p', 'zed', '-p', 'zed_credentials_provider',
            '--lib', '--bins', '--tests'
        )
        Invoke-NetworkTestGroup ($suites + @('--', '--test-threads=4'))
        # Other ignored agent tests authenticate with an external model provider.
        Invoke-SelectedIgnoredTests $suites @{
            agent = 'tests::test_terminal_tool_without_timeout_does_not_kill_handle'
            zed   = 'zed::tests::edit_state::test_window_edit_state_restoring_enabled'
        }
        Invoke-NetworkTestGroup @('-p', 'personal_power', '--doc')
    } else {
        Invoke-NetworkTestGroup @(
            '-p', 'agent', '-p', 'agent_ui', '-p', 'workspace', '-p', 'left_menu',
            '-p', 'settings_ui', '-p', 'second_brain_ui', '-p', 'zed_credentials_provider', '--lib', '--',
            'personal_host', 'personal_access', 'personal_server', 'shutdown::tests',
            'left_menu_tests', 'local_engine::model_listener', 'personal_network_tests',
            'local_agents_ui::tests', 'local_engine::tests', 'local_models::tests', 'local_server_ui::tests',
            'release_builds_always_use_system_keychain', 'second_brain_ui_tests', 'close_window',
            'test_quit_without_worktrees_hot_exits'
        )
        Invoke-NetworkTestGroup @(
            '-p', 'second_brain', '--test', 'agent_writes', '--test', 'git_sync', '--', '--test-threads=4'
        )
        Invoke-NetworkTestGroup @(
            '-p', 'zed', '--bin', 'zed', '--', 'test_shutdown_guard_for_native_close_quit_and_restart',
            'test_quit_checks_all_workspaces', 'test_reload_checks_all_workspaces',
            'test_quit_preserves_focused_workspace'
        )
    }
    if ($Long) {
        Invoke-SelectedIgnoredTests $core @{
            personal_network    = 'tests::fifteen_minutes_offline'
            personal_network_ui = 'host::tests::fifteen_minutes_offline_with_the_native_agent'
            personal_project    = 'tests::terminal_survives_fifteen_minutes'
        }
    }
} finally {
    Pop-Location
}
