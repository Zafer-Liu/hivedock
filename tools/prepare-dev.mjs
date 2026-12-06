import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

function hasMediumIntegrity(path, inheritable) {
  try {
    // Read one ACL, without /T or permission changes. Match a known Medium
    // identity rather than accepting any mandatory label (including Low).
    const output = execFileSync('icacls.exe', [path], {
      encoding: 'utf8', windowsHide: true, timeout: 5_000,
    })
    const labels = output.split(/\r?\n/).filter(line => /\((?:NW|NR|NX)\)/.test(line))
    if (labels.length !== 1) return false
    const medium = /(?:Mandatory Label\\Medium Mandatory Level|\*?S-1-16-8192):((?:\([A-Z]+\))+)\s*$/i.exec(labels[0])
    if (!medium) return false
    const flags = medium[1].toUpperCase()
    return flags.includes('(NW)') && !flags.includes('(IO)') && (!inheritable || (
      flags.includes('(OI)') && flags.includes('(CI)') && !flags.includes('(NP)')
    ))
  } catch {
    // An unknown label or failed read never counts as a successful check.
    return false
  }
}

// A sandbox can label the checkout Low. Executables inherit that label and
// Windows then launches them at Low integrity, denying writes to normal AppData
// even when the database ACL grants full access. Override inheritance only for
// Cargo's disposable build output; keep the checkout and user data permissions.
export function prepareDevelopmentTarget(directory) {
  if (process.platform !== 'win32') return false
  const target = resolve(directory)
  mkdirSync(target, { recursive: true })
  console.log('[dev] Checking Windows integrity on Cargo build output...')
  let changed = false
  const repair = (path, inheritable) => {
    const level = inheritable ? '(OI)(CI)M' : 'M'
    console.log(`[dev] Setting Medium integrity on ${path}${inheritable ? ' (a large tree can take several minutes)' : ''}...`)
    try {
      execFileSync('icacls.exe', [path, '/setintegritylevel', level], {
        stdio: 'inherit', windowsHide: true,
      })
      changed = true
    } catch (cause) {
      throw new Error(`Cannot set normal Windows integrity on Cargo build output ${path}; development executables may be unable to write AppData.`, { cause })
    }
  }
  if (!hasMediumIntegrity(target, true)) {
    repair(target, true)
    // When icacls rendered the label in an unrecognized format, retain the
    // original full repair rather than running it again at every subdirectory.
    if (!hasMediumIntegrity(target, true)) return changed
  }
  // An interrupted repair may already have labeled the root. Check Cargo's
  // output paths as well, fixing only the branch or file still affected.
  const debug = join(target, 'debug')
  for (const path of [debug, join(debug, 'deps'), join(debug, 'build')]) {
    if (existsSync(path) && !hasMediumIntegrity(path, true)) repair(path, true)
  }
  for (const name of ['hivedock.exe', 'mcp-relay.exe', 'mcp-launcher.exe']) {
    const path = join(debug, name)
    if (existsSync(path) && !hasMediumIntegrity(path, false)) repair(path, false)
  }
  if (!changed) console.log('[dev] Windows integrity is already prepared; skipping the build directory update.')
  return changed
}

// Windows keeps running executables locked, including a GUI hidden in the tray.
// Match the full build path so installed apps and other checkouts are untouched.
export function stopDevelopmentApp(executable) {
  if (process.platform !== 'win32') return
  const script = `
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {
$expected = [IO.Path]::GetFullPath($env:AGENT_MANAGER_DEV_EXE)
$instances = @(Get-CimInstance Win32_Process -Filter "Name = 'hivedock.exe'" |
  Where-Object { $_.ExecutablePath -and [IO.Path]::GetFullPath($_.ExecutablePath) -eq $expected })
if ($instances | Where-Object { $_.CommandLine -match '(?:^|[\\s"])(?:--mcp-memory|--mcp-relay)(?:[\\s"]|$)' }) {
  throw 'The development executable is serving an MCP connection. Stop that connection before rebuilding; use the standalone MCP launcher for persistent connections.'
}
foreach ($instance in $instances) {
  $appProcess = Get-Process -Id $instance.ProcessId -ErrorAction SilentlyContinue
  if ($appProcess -and $appProcess.Path -eq $expected) {
    Write-Output "[dev] Stopping previous development app (PID $($instance.ProcessId))"
    Stop-Process -InputObject $appProcess -Force
    if (-not $appProcess.WaitForExit(10000)) {
      throw 'The previous development app did not exit; its executable is still locked.'
    }
  }
}
} catch {
  [Console]::Error.WriteLine($_.Exception.Message)
  exit 1
}
`
  execFileSync('powershell.exe', [
    '-NoProfile', '-NonInteractive', '-OutputFormat', 'Text',
    '-EncodedCommand', Buffer.from(script, 'utf16le').toString('base64'),
  ], {
    env: { ...process.env, AGENT_MANAGER_DEV_EXE: resolve(executable) },
    stdio: 'inherit',
    windowsHide: true,
  })
}

export function cargoTargetDirectory(directory, { env = process.env, run = execFileSync } = {}) {
  // Use the same cwd and environment as the package's cargo build.
  const { target_directory: target } = JSON.parse(run('cargo', [
    'metadata', '--no-deps', '--format-version', '1',
  ], { cwd: directory, env, encoding: 'utf8', windowsHide: true }))
  if (typeof target !== 'string' || !target) throw new Error('Cargo did not return a target directory')
  return target
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href && process.platform === 'win32') {
  const tauri = fileURLToPath(new URL('../src-tauri', import.meta.url))
  console.log('[dev] Resolving the Cargo target directory...')
  const target = cargoTargetDirectory(tauri)
  console.log('[dev] Checking for a previous development app...')
  stopDevelopmentApp(join(target, 'debug', 'hivedock.exe'))
  prepareDevelopmentTarget(target)
  console.log('[dev] Windows preparation complete.')
}
