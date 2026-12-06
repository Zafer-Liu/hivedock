import { execFileSync } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { cargoTargetDirectory } from './prepare-dev.mjs'

// Never wake Cargo or the desktop watcher by republishing identical bytes.
// A background publisher may read these paths: publish changed files atomically.
function publishBinary(source, destination) {
  if (existsSync(destination) && statSync(source).size === statSync(destination).size
    && readFileSync(source).equals(readFileSync(destination))) return
  const temporary = `${destination}.${process.pid}.tmp`
  try {
    copyFileSync(source, temporary)
    renameSync(temporary, destination)
  } finally {
    rmSync(temporary, { force: true })
  }
}

export function buildMcpSidecars(root, { release = false, env = process.env, run = execFileSync } = {}) {
  const tauri = join(root, 'src-tauri')
  const launcher = join(tauri, 'mcp-launcher')
  // CI pins the release target. Keep a normal local relay build in Cargo's
  // host artifact directory, the same one that Tauri dev's cargo run uses.
  const explicitTarget = env.TAURI_TARGET_TRIPLE
  const target = explicitTarget ?? run('rustc', ['-vV'], { cwd: tauri, env, encoding: 'utf8' })
    .match(/^host: (.+)$/m)?.[1]
  if (!target) throw new Error('Cannot determine the Rust target triple')
  const suffix = target.includes('windows') ? '.exe' : ''
  const profile = release ? 'release' : 'debug'
  const launcherTarget = cargoTargetDirectory(launcher, { env, run })
  const appTarget = cargoTargetDirectory(tauri, { env, run })

  const launcherArgs = ['build', '--target', target]
  if (release) launcherArgs.push('--release')
  run('cargo', launcherArgs, { cwd: launcher, env, stdio: 'inherit' })
  const destination = join(tauri, 'binaries')
  mkdirSync(destination, { recursive: true })
  const launcherSource = join(launcherTarget, target, profile, `mcp-launcher${suffix}`)
  const bundledLauncher = join(destination, `mcp-launcher-${target}${suffix}`)
  publishBinary(launcherSource, bundledLauncher)
  if (!release) publishBinary(launcherSource, join(destination, `mcp-launcher${suffix}`))
  if (suffix === '.exe') {
    publishBinary(join(launcherTarget, target, profile, 'agent-manager-compat.exe'),
      join(destination, `agent-manager-${target}.exe`))
  }

  // Tauri requires a target-suffixed externalBin even to build the relay,
  // which links the app library. Updating that input after a debug build
  // invalidates the library for the very next cargo run. Bootstrap it only
  // if missing, then publish the real debug relay at the unsuffixed path
  // preferred by the debug sidecar installer. Release still bundles the real one.
  const relayBundled = join(destination, `mcp-relay-${target}${suffix}`)
  if (!existsSync(relayBundled)) publishBinary(bundledLauncher, relayBundled)
  const relayArgs = ['build', '--bin', 'mcp-relay']
  const relayEnv = { ...env }
  if (release) {
    relayArgs.push('--release')
    const sequence = env.SOURCE_DATE_EPOCH ? Number(env.SOURCE_DATE_EPOCH) * 1000 : Date.now()
    if (!Number.isSafeInteger(sequence) || sequence <= 0) throw new Error('Invalid relay build sequence')
    relayEnv.VIBE_MCP_RELAY_BUILD_SEQUENCE = String(sequence)
  } else {
    // Match Tauri dev and let Cargo's build script supply a cached sequence.
    relayArgs.push('--no-default-features')
    delete relayEnv.VIBE_MCP_RELAY_BUILD_SEQUENCE
  }
  if (explicitTarget) relayArgs.push('--target', explicitTarget)
  run('cargo', relayArgs, { cwd: tauri, env: relayEnv, stdio: 'inherit' })
  const relaySource = explicitTarget
    ? join(appTarget, explicitTarget, profile, `mcp-relay${suffix}`)
    : join(appTarget, profile, `mcp-relay${suffix}`)
  publishBinary(relaySource, release ? relayBundled : join(destination, `mcp-relay${suffix}`))
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  buildMcpSidecars(fileURLToPath(new URL('..', import.meta.url)), { release: process.argv.includes('--release') })
}
