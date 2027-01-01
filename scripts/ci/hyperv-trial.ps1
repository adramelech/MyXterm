# Runs what crates/virt/src/hyperv.rs sends on this computer's own Hyper-V, through cmd.exe as OpenSSH for Windows does,
# and reads the answers with the same code (crates/virt/examples/hyperv.rs). It makes machines without a disk and removes
# those again, by their ID, and nothing else. Only on a runner of GitHub's own that has no machine yet.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'for a throw-away runner of GitHub only' }
if (@(Get-VM).Count -ne 0) { throw 'this computer has virtual machines already: nothing was touched' }
$made = [System.Collections.Generic.List[guid]]::new()
$tool = 'target\debug\examples\hyperv.exe'
$script:bad = 0

function Say($ok, $what) {
    if ($ok) { "ok    $what" } else { "WRONG $what"; $script:bad++ }
}

# The command as sshd gives it to cmd.exe; only standard output counts.
function Send($command, $answer) {
    $time = Measure-Command { cmd.exe /d /c "$command > $answer 2> stderr.txt" }
    "      $([int]$time.TotalMilliseconds) ms, $((Get-Item $answer).Length) bytes, stderr $((Get-Item stderr.txt).Length) bytes"
}

# What the host really said, for the words MyXterm looks for.
function Raw($answer) {
    $part = (Get-Content $answer -Raw) -split ' '
    if ($part.Count -ge 2) { "      raw: " + [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($part[1].Trim())) }
}

# From a new process each time: Hyper-V's module keeps what it knew in this one.
function State-Now($vm) { "$(powershell.exe -NoProfile -Command "[string](Get-VM -Id '$($vm.Id)').State")".Trim() }
function Count-Now($where) { [int](powershell.exe -NoProfile -Command "@(Get-VM | Where-Object { $where }).Count") }

function Tool($arguments, $answer) {
    $out = cmd.exe /d /c "$tool $arguments < $answer 2>&1"
    $script:code = $LASTEXITCODE
    ($out -join "`n")
}

function Read-List { Send (& $tool list) 'list.txt'; $script:list = Tool 'show' 'list.txt'; $script:list }

function Try-Act($act, $name) {
    $command = Tool "$act $name" 'list.txt'
    Send $command 'act.txt'
    $script:said = Tool 'done' 'act.txt'
    Raw 'act.txt'
    "      $act $name -> code $script:code $script:said"
}

function New-Test($name) {
    $vm = New-VM -Name $name -NoVHD -Generation 2 -MemoryStartupBytes 64MB
    $made.Add($vm.Id)
    $vm
}

'--- no machine'
Read-List
Say ($code -eq 0 -and $list -match 'list: \[\]') 'an empty list'
if ($code -ne 0) { Get-Content stderr.txt -Raw; throw 'the host does not read the program' }

'--- one machine'
$web = New-Test 'web'
Read-List
Say ($code -eq 0 -and $list -match [regex]::Escape($web.Id.ToString())) 'one machine, its own GUID'
Say ($list -match 'state: Off') 'it is off'

'--- start'
Try-Act 'start' 'web'
$now = State-Now $web
Say ($code -eq 0 -and $now -eq 'Running') "started: $now"
Read-List
Say ($list -match 'state: Running') 'the list says so'

'--- shut down a machine that has no system'
Try-Act 'shutdown' 'web'
Say ($code -ne 0 -and $said -match 'CantBeAsked') 'refused, with words'
$now = State-Now $web
Say ($now -eq 'Running') "and not cut: $now"

'--- turn off'
Try-Act 'off' 'web'
$now = State-Now $web
Say ($code -eq 0 -and $now -eq 'Off') "off: $now"
Try-Act 'off' 'web'
Say ($code -ne 0 -and $said -match 'OtherState') 'a second time: refused, the list is old'

'--- saved since the list'
Read-List
Try-Act 'start' 'web'
Read-List
Get-VM -Id $web.Id | Save-VM
Say ((State-Now $web) -eq 'Saved') 'saved by somebody else'
Try-Act 'off' 'web'
$now = State-Now $web
Say ($code -ne 0 -and $said -match 'OtherState' -and $now -eq 'Saved') "its memory is kept: $now"
Get-VM -Id $web.Id | Remove-VMSavedState

'--- names'
New-Test ("B" + [char]0xfc + "cher " + [char]0x4e2d) | Out-Null
New-Test "x'; Remove-VM * -Force #" | Out-Null
$twin = New-Test 'web'
Read-List
Say ($code -eq 0 -and ([regex]::Matches($list, 'state:')).Count -eq 4) 'four machines'
[IO.File]::WriteAllText('shown.txt', $list)
Say ((Count-Now '$true') -eq 4) 'none was removed'

'--- renamed and removed since the list'
Rename-VM -VM $twin -NewName 'other'
Rename-VM -VM $web -NewName 'db'
Try-Act 'start' 'web'
Say ($code -ne 0 -and $said -match 'NotTheSame') 'another name: refused'
Say ((Count-Now '$_.State -ne ''Off''') -eq 0) 'nothing started'
foreach ($id in $made) { Get-VM -Id $id | Remove-VM -Force }
Say ((Count-Now '$true') -eq 0) 'only our own machines were here'
Try-Act 'start' 'web'
Say ($code -ne 0 -and $said -match 'NotTheSame') 'gone: refused'

'--- an account that may not'
$secret = ConvertTo-SecureString ([guid]::NewGuid().ToString() + 'aA1!') -AsPlainText -Force
New-LocalUser 'plain' -Password $secret | Out-Null
$as = [pscredential]::new("$env:COMPUTERNAME\plain", $secret)
New-Item -ItemType Directory C:\plain | Out-Null
icacls C:\plain /grant 'plain:(OI)(CI)F' | Out-Null
(& $tool list) + ' > C:\plain\out.txt' | Set-Content C:\plain\list.cmd -Encoding ascii
try {
    Start-Process cmd.exe -ArgumentList '/d', '/c', 'C:\plain\list.cmd' -Credential $as -WorkingDirectory C:\plain -Wait -LoadUserProfile
    Copy-Item C:\plain\out.txt plain.txt
    $said = Tool 'show' 'plain.txt'
    Raw 'plain.txt'
    "      $said"
    Say ($said -match 'NotAllowed') 'said to be not allowed'
} catch { Say $false "not tried: $_" }

if ($script:bad) { throw "$script:bad wrong" }
# Else the exit code of the last program, a refusal that was expected, would be this script's.
exit 0
