'use strict';

// Windows. Observe only the selected PID. The ordinary form neither starts
// nor stops a host, and never visits its dashboard or touches its listeners.
//   node tests/idle.cjs --pid 1234 --seconds 600
//   $env:LAB_EXE = 'C:\path\to\built-with-lab-feature.exe'
//   node tests/idle.cjs --launch-lab --seconds 60
// Close the settings tab first so its status polling is not part of the run.

const { execFile, spawn } = require('node:child_process');
const { readFileSync } = require('node:fs');
const { isAbsolute, join } = require('node:path');
const { createInterface } = require('node:readline');
const { parseArgs, promisify } = require('node:util');
const { setTimeout: wait } = require('node:timers/promises');

const counters = String.raw`
$ErrorActionPreference = 'Stop'
$subjectId = [int]$env:LUMA_SAMPLE_PID
$span = [int]$env:LUMA_SAMPLE_SECONDS
$steps = [Math]::Min($span, 10)
$proc = Get-Process -Id $subjectId -ErrorAction Stop
$startId = $proc.StartTime
function Read-LumaSample {
  $counter = Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$subjectId" -OperationTimeoutSec 15
  $proc.Refresh()
  if ($proc.HasExited -or $proc.StartTime -ne $startId -or $null -eq $counter.WorkingSetPrivate) {
    throw "Target exited or Windows process counters are unavailable."
  }
  [ordered]@{
    workingSet = [long]$counter.WorkingSet
    privateWorkingSet = [long]$counter.WorkingSetPrivate
    privateCommit = [long]$counter.PrivateBytes
  }
}
# Warm the CIM provider before starting the measurement clock.
$samples = @(Read-LumaSample)
$cpuStart = $proc.TotalProcessorTime.Ticks
$watch = [Diagnostics.Stopwatch]::StartNew()
for ($i = 1; $i -le $steps; $i++) {
  $due = 1000.0 * $span * $i / $steps - $watch.Elapsed.TotalMilliseconds
  if ($due -gt 0) { Start-Sleep -Milliseconds ([int][Math]::Ceiling($due)) }
  $samples += Read-LumaSample
}
$cpuFinish = $proc.TotalProcessorTime.Ticks
$watch.Stop()
[ordered]@{
  pid = $subjectId
  name = $proc.ProcessName
  elapsedSeconds = $watch.Elapsed.TotalSeconds
  cpuMs = ($cpuFinish - $cpuStart) / 10000.0
  logicalProcessors = [Environment]::ProcessorCount
  samples = $samples
} | ConvertTo-Json -Depth 4 -Compress
`;

function integer(value, min, max, label) {
  const n = Number(value);
  if (!Number.isSafeInteger(n) || n < min || n > max) {
    throw Error(label + ' must be an integer from ' + min + ' to ' + max);
  }
  return n;
}

async function measure(pid, seconds, mode) {
  const shell = join(process.env.SystemRoot, 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  const { stdout } = await promisify(execFile)(
    shell, ['-NonInteractive', '-NoProfile', '-NoLogo', '-Command', counters],
    {
      windowsHide: true,
      timeout: (seconds + 60) * 1000,
      env: { ...process.env, LUMA_SAMPLE_PID: String(pid), LUMA_SAMPLE_SECONDS: String(seconds) }
    }
  );
  const stats = JSON.parse(stdout.trim());
  const onOneCpu = stats.cpuMs / (stats.elapsedSeconds * 10);
  const round = n => +n.toFixed(6);
  const summary = {
    mode, pid, name: stats.name, samples: stats.samples.length,
    elapsedSeconds: round(stats.elapsedSeconds), cpuMs: stats.cpuMs,
    cpuPercentOneCore: round(onOneCpu),
    cpuPercentMachine: round(onOneCpu / stats.logicalProcessors),
    logicalProcessors: stats.logicalProcessors, memoryMiB: {}
  };
  for (const key of ['workingSet', 'privateWorkingSet', 'privateCommit']) {
    const a = stats.samples.map(s => s[key] / 1048576);
    summary.memoryMiB[key] = {
      first: round(a[0]), mean: round(a.reduce((x, y) => x + y) / a.length),
      max: round(Math.max(...a)), last: round(a.at(-1))
    };
  }
  console.log(JSON.stringify(summary, null, 2));
}

async function withLab(seconds) {
  const exe = process.env.LAB_EXE;
  if (!exe || !isAbsolute(exe) || !readFileSync(exe).includes(Buffer.from('luma-lab-'))) {
    throw Error('Set LAB_EXE to the absolute path of a Luma Desk build with the lab feature.');
  }
  const child = spawn(exe, ['--lab'], { windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'] });
  const closed = new Promise(resolve => child.once('close', resolve));
  child.stdin.on('error', () => {}); // child may exit before the shutdown newline
  try {
    let access;const lines = createInterface({ input: child.stdout });
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(Error('Lab startup timed out')), 15000);
      timer.unref();
      child.once('error', reject);
      child.once('close', () => reject(Error('Lab exited during startup. Check the loopback port.')));
      lines.on('line', line => {
        // Do not print the dashboard capability or include it in the report.
        if (/^http:\/\/127\.0\.0\.1:(?:47890|47891)\/#[\w-]{43}$/.test(line)) {
          access=line;clearTimeout(timer);
          resolve();
        }
      });
    });
    if (process.env.LUMA_ENABLE_LAB === '1') {
      const local = new URL(access);
      if(local.hostname!=='127.0.0.1')throw Error('Expected loopback');
      const res=await fetch(local.origin+'/enable',{redirect:'error',signal:AbortSignal.timeout(10000),method:'POST',headers:{'Origin':local.origin,'X-Local-Key':local.hash.slice(1),'Content-Type':'application/json'},body:JSON.stringify({id:'lab'})});
      if(!res.ok)throw Error('Cannot enable test listener');
    }
    await wait(2000);
    await measure(child.pid, seconds, 'loopback-lab');
  } finally {
    child.stdin.end('\n');
    const timer = setTimeout(() => child.kill(), 5000);
    timer.unref();
    let deadline;
    try {
      await Promise.race([closed, new Promise((_, reject) => {
        deadline = setTimeout(() => reject(Error('Lab shutdown timed out')), 8000);
      })]);
    } finally {
      clearTimeout(timer);
      clearTimeout(deadline);
    }
  }
}

async function main() {
  if (process.platform !== 'win32') throw Error('Windows process counters are required.');
  const { values, positionals } = parseArgs({
    options: { pid: { type: 'string' }, seconds: { type: 'string' }, 'launch-lab': { type: 'boolean' } },
    allowPositionals: true
  });
  const seconds = integer(values.seconds ?? '60', 1, 86400, 'Seconds');
  const pid = values.pid ?? positionals[0] ?? process.env.LAB_PID;
  if (positionals.length > 1 || (positionals.length && values.pid) || (!!pid === !!values['launch-lab'])) {
    throw Error('Specify --pid NUMBER or --launch-lab, plus optional --seconds NUMBER.');
  }
  if (values['launch-lab']) await withLab(seconds);
  else await measure(integer(pid, 1, 2147483647, 'PID'), seconds, 'existing-process');
}

main().catch(err => {
  console.error(err.stderr?.trim() || err.message);
  process.exitCode = 1;
});
