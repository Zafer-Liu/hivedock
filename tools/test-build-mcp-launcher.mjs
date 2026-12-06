import assert from 'node:assert/strict'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { buildMcpSidecars } from './build-mcp-launcher.mjs'

const HOST = 'x86_64-pc-windows-msvc'

function fixture(context) {
  const root = mkdtempSync(join(tmpdir(), 'agent-manager-sidecars-'))
  context.after(() => rmSync(root, { recursive: true, force: true }))
  const tauri = join(root, 'src-tauri')
  const launcher = join(tauri, 'mcp-launcher')
  const bundled = join(tauri, 'binaries')
  // Keep the two Cargo target directories away from their default locations.
  const appTarget = join(root, 'app output')
  const launcherTarget = join(root, 'launcher output')
  const builds = []
  let relay = 'first relay'
  const run = (program, args, options) => {
    if (program === 'rustc') {
      assert.deepEqual(args, ['-vV'])
      assert.equal(options.cwd, tauri)
      return `host: ${HOST}\n`
    }
    assert.equal(program, 'cargo')
    assert.ok(options.cwd === tauri || options.cwd === launcher)
    const isLauncher = options.cwd === launcher
    const targetDirectory = isLauncher ? launcherTarget : appTarget
    if (args[0] === 'metadata') return JSON.stringify({ target_directory: targetDirectory })
    assert.equal(args[0], 'build')
    assert.ok(existsSync(bundled) || isLauncher, 'externalBin bootstrap must precede the app build')
    const targetIndex = args.indexOf('--target')
    const target = targetIndex < 0 ? undefined : args[targetIndex + 1]
    const suffix = (target ?? HOST).includes('windows') ? '.exe' : ''
    const release = args.includes('--release')
    const name = isLauncher ? 'mcp-launcher' : 'mcp-relay'
    if (!isLauncher) {
      assert.ok(existsSync(join(bundled, `mcp-launcher-${target ?? HOST}${suffix}`)))
      assert.ok(existsSync(join(bundled, `mcp-relay-${target ?? HOST}${suffix}`)))
    }
    const profile = release ? 'release' : 'debug'
    const directory = target ? join(targetDirectory, target, profile) : join(targetDirectory, profile)
    const executable = join(directory, `${name}${suffix}`)
    mkdirSync(dirname(executable), { recursive: true })
    writeFileSync(executable, isLauncher ? 'launcher' : relay)
    if (isLauncher && suffix === '.exe') writeFileSync(join(directory, 'agent-manager-compat.exe'), 'legacy shim')
    builds.push({ name, args, env: options.env })
  }
  return { root, bundled, run, builds, setRelay(content) { relay = content } }
}

function setOldMtime(path) {
  const date = new Date('2020-01-01T00:00:00Z')
  utimesSync(path, date, date)
  return statSync(path).mtimeMs
}

test('dev publishing keeps Tauri inputs stable on identical and changed relay builds', (context) => {
  const { root, bundled, run, builds, setRelay } = fixture(context)
  const env = { VIBE_MCP_RELAY_BUILD_SEQUENCE: 'stale-env' }
  const build = () => buildMcpSidecars(root, { env, run })
  build()
  const watchedRelay = join(bundled, `mcp-relay-${HOST}.exe`)
  const watchedLauncher = join(bundled, `mcp-launcher-${HOST}.exe`)
  const devRelay = join(bundled, 'mcp-relay.exe')
  assert.equal(readFileSync(watchedRelay, 'utf8'), 'launcher', 'first debug build seeds the watched path')
  assert.equal(readFileSync(devRelay, 'utf8'), 'first relay')
  const legacyShim = join(bundled, `agent-manager-${HOST}.exe`)
  assert.equal(readFileSync(legacyShim, 'utf8'), 'legacy shim')
  const paths = [watchedRelay, watchedLauncher, legacyShim, devRelay]
  const originalTimes = paths.map(setOldMtime)

  build()
  assert.deepEqual(paths.map(path => statSync(path).mtimeMs), originalTimes, 'no-op builds must not republish')
  setRelay('other relay')
  build()
  assert.equal(readFileSync(devRelay, 'utf8'), 'other relay')
  assert.equal(statSync(watchedRelay).mtimeMs, originalTimes[0])
  assert.equal(statSync(watchedLauncher).mtimeMs, originalTimes[1])
  assert.equal(readFileSync(watchedRelay, 'utf8'), 'launcher')
  for (const relay of builds.filter(build => build.name === 'mcp-relay')) {
    assert.deepEqual(relay.args, ['build', '--bin', 'mcp-relay', '--no-default-features'])
    assert.equal(relay.env.VIBE_MCP_RELAY_BUILD_SEQUENCE, undefined, 'Cargo owns the dev sequence')
  }
  assert.equal(env.VIBE_MCP_RELAY_BUILD_SEQUENCE, 'stale-env', 'do not mutate the caller environment')
})

test('release publishes the actual target relay and preserves the explicit build sequence', (context) => {
  const { root, bundled, run, builds, setRelay } = fixture(context)
  const target = 'aarch64-apple-darwin'
  const env = { TAURI_TARGET_TRIPLE: target, SOURCE_DATE_EPOCH: '1700000000' }
  setRelay('bundled release relay')
  buildMcpSidecars(root, { release: true, env, run })
  const bundledRelay = join(bundled, `mcp-relay-${target}`)
  assert.equal(readFileSync(bundledRelay, 'utf8'), 'bundled release relay')
  assert.ok(!existsSync(join(bundled, 'mcp-relay')))
  assert.deepEqual(builds[0].args, ['build', '--target', target, '--release'])
  assert.deepEqual(builds[1].args, ['build', '--bin', 'mcp-relay', '--release', '--target', target])
  assert.equal(builds[1].env.VIBE_MCP_RELAY_BUILD_SEQUENCE, '1700000000000')

  setRelay('debug relay for same target')
  buildMcpSidecars(root, { env, run })
  assert.equal(readFileSync(bundledRelay, 'utf8'), 'bundled release relay', 'debug must not overwrite a real bundle')
  assert.equal(readFileSync(join(bundled, 'mcp-relay'), 'utf8'), 'debug relay for same target')
})
