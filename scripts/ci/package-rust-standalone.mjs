import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(SCRIPT_DIR, '..', '..');
const MAX_BINARY_BYTES = 40 * 1024 * 1024;
const SUPPORTED_PLATFORMS = new Set(['linux-x64', 'linux-arm64', 'darwin-arm64', 'win32-x64']);
const REQUIRED_CORE_COMMANDS = Object.freeze([
  'setup',
  'calculation',
  'library',
  'report',
  'doctor',
  'auth',
  'dataset',
  'review',
  'study',
  'release',
]);
const REQUIRED_RUNTIME_SUPPORT = Object.freeze(['runtime ', 'pcr ']);
const REQUIRED_PACKAGE_TOOLS = Object.freeze(['validation ', 'dataset import-lca ']);

function sha256Hex(buffer) {
  return createHash('sha256').update(buffer).digest('hex');
}

function sha256File(filePath) {
  return sha256Hex(readFileSync(filePath));
}

function resolvePlatformTuple() {
  const tuple = `${process.platform}-${process.arch}`;
  if (!SUPPORTED_PLATFORMS.has(tuple)) {
    throw new Error(
      `Unsupported host platform ${tuple}. Standalone Rust CLI supports only linux-x64, linux-arm64, darwin-arm64, and win32-x64.`,
    );
  }
  return tuple;
}

function walkFiles(root, current = root, out = []) {
  for (const entry of readdirSync(current, { withFileTypes: true })) {
    const fullPath = join(current, entry.name);
    if (entry.isDirectory()) {
      walkFiles(root, fullPath, out);
    } else if (entry.isFile()) {
      out.push(relative(root, fullPath).replaceAll('\\', '/'));
    } else {
      throw new Error(`Unexpected non-regular file in standalone bundle: ${fullPath}`);
    }
  }
  return out.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
}

function buildNoNodeEnv(tempRoot, { allowHostProbe = false } = {}) {
  if (process.platform === 'win32') {
    const systemRoot = process.env.SystemRoot ?? process.env.SYSTEMROOT ?? 'C:\\Windows';
    const system32 = join(systemRoot, 'System32');
    assert.equal(
      existsSync(join(system32, 'node.exe')),
      false,
      'System32 must not contain node.exe during zero-Node verification',
    );
    return {
      PATH: allowHostProbe ? system32 : '',
      SystemRoot: systemRoot,
      TEMP: tempRoot,
      TMP: tempRoot,
      USERPROFILE: tempRoot,
      LOCALAPPDATA: join(tempRoot, 'LocalAppData'),
      APPDATA: join(tempRoot, 'AppData'),
      TIANGONG_LCA_DISABLE_SESSION_CACHE: '1',
    };
  }

  let isolatedPath = '';
  if (allowHostProbe) {
    const probeDir = join(tempRoot, 'no-node-host-tools');
    mkdirSync(probeDir, { recursive: true });
    const toolName = process.platform === 'darwin' ? 'uname' : 'getconf';
    const candidates = [`/usr/bin/${toolName}`, `/bin/${toolName}`];
    const resolved = candidates.find((candidate) => existsSync(candidate));
    assert.ok(resolved, `Could not locate system ${toolName} binary for host probe`);
    const linkPath = join(probeDir, toolName);
    if (!existsSync(linkPath)) {
      symlinkSync(resolved, linkPath);
    }
    assert.equal(existsSync(join(probeDir, 'node')), false);
    isolatedPath = probeDir;
  }

  return {
    PATH: isolatedPath,
    HOME: tempRoot,
    TMPDIR: tempRoot,
    XDG_CACHE_HOME: join(tempRoot, 'xdg-cache'),
    XDG_CONFIG_HOME: join(tempRoot, 'xdg-config'),
    XDG_STATE_HOME: join(tempRoot, 'xdg-state'),
    TIANGONG_LCA_DISABLE_SESSION_CACHE: '1',
  };
}

function runSyncBinary(binaryPath, args, cwd, env) {
  const result = spawnSync(binaryPath, args, {
    cwd,
    env,
    encoding: 'utf8',
    shell: false,
    timeout: 60_000,
    maxBuffer: 16 * 1024 * 1024,
  });
  assert.ifError(result.error);
  return result;
}

function runAsyncBinary(binaryPath, args, cwd, env) {
  return new Promise((resolvePromise, rejectPromise) => {
    const child = spawn(binaryPath, args, {
      cwd,
      env,
      shell: false,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const timer = setTimeout(() => {
      child.kill();
    }, 30_000);
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += String(chunk);
    });
    child.stderr.on('data', (chunk) => {
      stderr += String(chunk);
    });
    child.once('error', (error) => {
      clearTimeout(timer);
      rejectPromise(error);
    });
    child.once('close', (status) => {
      clearTimeout(timer);
      resolvePromise({ status, stdout, stderr });
    });
  });
}

function createZeroNodeMockTidas(smokeRoot, fixtureTidasDir) {
  const versionReport = JSON.stringify({
    schema_version: 'tidas.operation-report.v1',
    command: 'version',
    status: 'succeeded',
    exit_class: 'success',
    completeness: 'complete',
    invocation: {
      schema_version: 'tidas.invocation-context.v1',
      input_policy: 'explicit-path-or-dash',
      report_destination: 'stdout',
      diagnostic_destination: 'stderr',
    },
    summary: {
      binary_version: '0.3.0',
      operation_report_schema: 'tidas.operation-report.v1',
    },
    diagnostics: [],
    artifacts: [],
    next_actions: [],
  });
  const importReport = JSON.stringify({
    schema_version: 'tidas.operation-report.v1',
    command: 'import',
    status: 'succeeded',
    exit_class: 'success',
    completeness: 'complete',
    invocation: {
      schema_version: 'tidas.invocation-context.v1',
      input_policy: 'explicit-path-or-dash',
      report_destination: 'stdout',
      diagnostic_destination: 'stderr',
    },
    summary: {
      import: {
        schema_version: 'tidas.import-execution-report.v1',
      },
    },
    diagnostics: [],
    artifacts: [],
    next_actions: [],
  });
  const versionJsonPath = join(smokeRoot, 'mock-tidas-version.json');
  const importJsonPath = join(smokeRoot, 'mock-tidas-import.json');
  writeFileSync(versionJsonPath, `${versionReport}\n`, 'utf8');
  writeFileSync(importJsonPath, `${importReport}\n`, 'utf8');

  if (process.platform === 'win32') {
    const stubPath = join(smokeRoot, 'mock-tidas.cmd');
    const lines = [
      '@echo off',
      'setlocal enabledelayedexpansion',
      'if "%~1"=="version" (',
      `  type "${versionJsonPath}"`,
      '  exit /b 0',
      ')',
      'set "OUT_DIR="',
      ':loop',
      'if "%~1"=="" goto done',
      'if "%~1"=="--output" (',
      '  set "OUT_DIR=%~2"',
      '  shift',
      ')',
      'shift',
      'goto loop',
      ':done',
      'mkdir "%OUT_DIR%\\tidas" >nul 2>nul',
      `xcopy /E /I /Y /Q "${fixtureTidasDir}\\*" "%OUT_DIR%\\tidas\\" >nul`,
      `type "${importJsonPath}"`,
      'exit /b 0',
      '',
    ];
    writeFileSync(stubPath, lines.join('\r\n'), 'utf8');
    return stubPath;
  }

  const stubPath = join(smokeRoot, 'mock-tidas.sh');
  const script = [
    '#!/bin/sh',
    'set -eu',
    'if [ "${1:-}" = "version" ]; then',
    `  /bin/cat '${versionJsonPath.replaceAll("'", "'\\''")}'`,
    '  exit 0',
    'fi',
    'out_dir=""',
    'while [ "$#" -gt 0 ]; do',
    '  if [ "$1" = "--output" ]; then',
    '    out_dir="$2"',
    '    shift 2',
    '  else',
    '    shift',
    '  fi',
    'done',
    '/bin/mkdir -p "$out_dir/tidas"',
    `/bin/cp -R '${fixtureTidasDir.replaceAll("'", "'\\''")}'/. "$out_dir/tidas/"`,
    `/bin/cat '${importJsonPath.replaceAll("'", "'\\''")}'`,
    '',
  ].join('\n');
  writeFileSync(stubPath, script, 'utf8');
  chmodSync(stubPath, 0o755);
  return stubPath;
}

function createSampleLibraryProcessFixture(inputDir) {
  for (const sub of ['unitgroups', 'flowproperties', 'flows', 'processes']) {
    mkdirSync(join(inputDir, sub), { recursive: true });
  }
  const ugId = '93a60a56-a3c8-22da-a746-0800200c9a66';
  const fpId = '93a60a56-a3c8-11da-a746-0800200b9a66';
  const prodFlowId = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
  const elemFlowId = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
  const processId = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';

  writeFileSync(
    join(inputDir, 'unitgroups', `${ugId}_01.00.000.json`),
    JSON.stringify({
      unitGroupDataSet: {
        unitGroupInformation: {
          dataSetInformation: { 'common:UUID': ugId },
          quantitativeReference: { referenceToReferenceUnit: '0' },
        },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
        },
        units: { unit: [{ '@dataSetInternalID': '0', name: 'kg' }] },
      },
    }),
  );
  writeFileSync(
    join(inputDir, 'flowproperties', `${fpId}_01.00.000.json`),
    JSON.stringify({
      flowPropertyDataSet: {
        flowPropertiesInformation: {
          dataSetInformation: { 'common:UUID': fpId },
          quantitativeReference: {
            referenceToReferenceUnitGroup: { '@refObjectId': ugId, '@version': '01.00.000' },
          },
        },
        administrativeInformation: {
          publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
        },
      },
    }),
  );
  for (const [id, flowType] of [
    [prodFlowId, 'Product flow'],
    [elemFlowId, 'Elementary flow'],
  ]) {
    writeFileSync(
      join(inputDir, 'flows', `${id}_01.00.000.json`),
      JSON.stringify({
        flowDataSet: {
          flowInformation: {
            dataSetInformation: { 'common:UUID': id },
            quantitativeReference: { referenceToReferenceFlowProperty: '0' },
          },
          modellingAndValidation: { LCIMethod: { typeOfDataSet: flowType } },
          administrativeInformation: {
            publicationAndOwnership: { 'common:dataSetVersion': '01.00.000' },
          },
          flowProperties: {
            flowProperty: {
              '@dataSetInternalID': '0',
              referenceToFlowPropertyDataSet: { '@refObjectId': fpId, '@version': '01.00.000' },
            },
          },
        },
      }),
    );
  }
  writeFileSync(
    join(inputDir, 'processes', `${processId}_01.00.000.json`),
    JSON.stringify({
      processDataSet: {
        processInformation: {
          dataSetInformation: {
            'common:UUID': processId,
            name: {
              baseName: [{ '@xml:lang': 'en', '#text': 'Standalone Rust smoke electricity mix' }],
            },
          },
          quantitativeReference: {
            '@type': 'Reference flow(s)',
            referenceToReferenceFlow: '0',
          },
          geography: {
            locationOfOperationSupplyOrProduction: { '@location': 'CN' },
          },
        },
        modellingAndValidation: {
          LCIMethodAndAllocation: {
            typeOfDataSet: 'LCI result',
          },
        },
        administrativeInformation: {
          publicationAndOwnership: {
            'common:dataSetVersion': '01.00.000',
          },
        },
        exchanges: {
          exchange: [
            {
              '@dataSetInternalID': '0',
              exchangeDirection: 'Output',
              meanAmount: '1',
              resultingAmount: '1',
              referenceToFlowDataSet: {
                '@type': 'flow data set',
                '@refObjectId': prodFlowId,
                '@version': '01.00.000',
                'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'Electricity product' }],
              },
            },
            {
              '@dataSetInternalID': '1',
              exchangeDirection: 'Output',
              meanAmount: '0.52',
              resultingAmount: '0.52',
              referenceToFlowDataSet: {
                '@type': 'flow data set',
                '@refObjectId': elemFlowId,
                '@version': '01.00.000',
                'common:shortDescription': [{ '@xml:lang': 'en', '#text': 'Carbon dioxide' }],
              },
            },
          ],
        },
      },
    }),
  );
  return processId;
}

async function verifyLoopbackInterruptionRecovery(binaryPath, tempRoot, baseEnv) {
  const actor = '11111111-1111-4111-8111-111111111111';
  const client = '33333333-3333-4333-8333-333333333333';
  const token = `eyJhbGciOiJub25lIn0.${Buffer.from(
    JSON.stringify({ sub: actor, client_id: client }),
  ).toString('base64url')}.synthetic-standalone-signature`;
  const receivedCreates = [];
  let dropFirstCreate = true;

  const server = createServer(async (request, response) => {
    const send = (payload) => {
      response.writeHead(200, { 'Content-Type': 'application/json' });
      response.end(JSON.stringify(payload));
    };
    if (request.url === '/auth/v1/user') {
      send({ id: actor, email: 'standalone-smoke@example.test', role: 'authenticated' });
      return;
    }
    let body = '';
    for await (const chunk of request) {
      body += String(chunk);
    }
    const parsed = JSON.parse(body);
    if (parsed.operation === 'capability.read') {
      send({
        schemaVersion: parsed.schemaVersion,
        requestId: parsed.requestId,
        ok: true,
        data: {
          type: 'capabilities',
          contractVersion: '2.0.0',
          runtimeEnabled: true,
          operations: ['capability.read', 'study.create'],
          profiles: [],
        },
      });
      return;
    }
    receivedCreates.push(parsed);
    if (dropFirstCreate) {
      dropFirstCreate = false;
      response.destroy();
      return;
    }
    send({
      schemaVersion: parsed.schemaVersion,
      requestId: parsed.requestId,
      ok: true,
      data: {
        type: 'study',
        value: {
          studyId: 'standalone-recovered-study',
          revision: 1,
          scope: { kind: 'user', id: actor },
          title: parsed.title,
          status: 'active',
          currentRevisionId: null,
        },
      },
    });
  });

  await new Promise((resolvePromise) => {
    server.listen(0, '127.0.0.1', resolvePromise);
  });

  try {
    const address = server.address();
    assert.ok(address && typeof address === 'object');
    const studyEnv = {
      ...baseEnv,
      TIANGONG_LCA_API_BASE_URL: `http://127.0.0.1:${address.port}`,
      TIANGONG_LCA_AUTH_MODE: 'access-token',
      TIANGONG_LCA_ACCESS_TOKEN: token,
      TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'fixture-public-key',
    };
    const inputPath = join(tempRoot, 'study-create.json');
    const stateDir = join(tempRoot, 'study-state');
    writeFileSync(
      inputPath,
      JSON.stringify({ title: 'Standalone zero-Node recovery proof', scope: { kind: 'personal' } }),
    );

    const first = await runAsyncBinary(
      binaryPath,
      ['study', 'create', '--input', inputPath, '--state-dir', stateDir, '--json'],
      tempRoot,
      studyEnv,
    );
    assert.equal(first.status, 1, first.stdout || first.stderr);
    const failure = JSON.parse(first.stderr).error;
    assert.equal(failure.code, 'STUDY_TRANSPORT_UNKNOWN');
    assert.equal(receivedCreates.length, 1, 'interrupted write must never auto-retry');
    const intentFile = failure.details.intentFile;
    const intentBytes = readFileSync(intentFile);
    assert.equal(
      intentBytes.toString('utf8').includes(token),
      false,
      'persisted study intent must never contain access tokens',
    );

    const recovered = await runAsyncBinary(
      binaryPath,
      ['study', 'request', 'recover', '--intent-file', intentFile, '--json'],
      tempRoot,
      studyEnv,
    );
    assert.equal(recovered.status, 0, recovered.stderr || recovered.stdout);
    assert.equal(JSON.parse(recovered.stdout).data.value.studyId, 'standalone-recovered-study');
    assert.equal(receivedCreates.length, 2);
    assert.deepEqual(receivedCreates[0], receivedCreates[1]);
    assert.deepEqual(readFileSync(intentFile), intentBytes);
  } finally {
    server.closeAllConnections();
    await new Promise((resolvePromise, rejectPromise) => {
      server.close((error) => {
        if (error) {
          rejectPromise(error);
        } else {
          resolvePromise();
        }
      });
    });
  }
}

function parseCliArgs(argv) {
  let outDir = null;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--out-dir') {
      outDir = argv[i + 1] ?? null;
      if (!outDir) {
        throw new Error('--out-dir requires a directory path');
      }
      i += 1;
    } else {
      throw new Error(`Unknown option: ${arg}`);
    }
  }
  return { outDir };
}

async function main() {
  const { outDir } = parseCliArgs(process.argv.slice(2));
  const platformTuple = resolvePlatformTuple();
  const packageJson = JSON.parse(readFileSync(join(REPO_ROOT, 'package.json'), 'utf8'));
  const version = String(packageJson.version);
  const exeName = process.platform === 'win32' ? 'tiangong-lca.exe' : 'tiangong-lca';
  const releaseBinary = join(REPO_ROOT, 'target', 'release', exeName);

  assert.equal(existsSync(releaseBinary), true, `Missing release binary: ${releaseBinary}`);
  const binaryStat = statSync(releaseBinary);
  assert.equal(binaryStat.isFile(), true, `Release binary is not a regular file: ${releaseBinary}`);
  assert.ok(
    binaryStat.size > 0 && binaryStat.size <= MAX_BINARY_BYTES,
    `Standalone binary size ${binaryStat.size} exceeds ${MAX_BINARY_BYTES} byte (40 MiB) ceiling`,
  );

  const workRoot = mkdtempSync(join(tmpdir(), 'tiangong-cli-rust-standalone-'));
  try {
    const stageDir = join(workRoot, 'stage');
    const artifactDir = outDir ? resolve(outDir) : join(workRoot, 'artifacts');
    const extractDir = join(workRoot, 'extracted');
    const smokeRoot = join(workRoot, 'smoke');
    mkdirSync(join(stageDir, 'bin'), { recursive: true });
    mkdirSync(join(stageDir, 'assets'), { recursive: true });
    mkdirSync(artifactDir, { recursive: true });
    mkdirSync(extractDir, { recursive: true });
    mkdirSync(smokeRoot, { recursive: true });

    const stagedBinary = join(stageDir, 'bin', exeName);
    cpSync(releaseBinary, stagedBinary);
    if (process.platform !== 'win32') {
      chmodSync(stagedBinary, 0o755);
    }
    cpSync(join(REPO_ROOT, 'LICENSE'), join(stageDir, 'LICENSE'));
    cpSync(join(REPO_ROOT, 'README.md'), join(stageDir, 'README.md'));
    for (const assetRel of [
      'reply-templates',
      'report',
      'tidas-schemas',
      'tidas-spec-source.json',
      'tidas-public-rules',
    ]) {
      cpSync(join(REPO_ROOT, 'assets', assetRel), join(stageDir, 'assets', assetRel), {
        recursive: true,
      });
    }

    const stagedFiles = walkFiles(stageDir);
    const forbiddenBundleEntries = stagedFiles.filter(
      (file) =>
        /\.(?:js|mjs|cjs|ts|mts|cts)$/iu.test(file) ||
        file === 'package.json' ||
        file.startsWith('node_modules/') ||
        file.startsWith('assets/model-result-kernel/') ||
        file.startsWith('assets/study-contract/') ||
        file.startsWith('assets/study-renderer/'),
    );
    assert.deepEqual(
      forbiddenBundleEntries,
      [],
      `Standalone Rust bundle must not ship JS/Node/embedded-JS-asset files: ${JSON.stringify(forbiddenBundleEntries)}`,
    );

    const archiveExt = process.platform === 'win32' ? 'zip' : 'tar.gz';
    const archiveName = `tiangong-lca-v${version}-${platformTuple}.${archiveExt}`;
    const archivePath = join(artifactDir, archiveName);
    if (process.platform === 'win32') {
      execFileSync('tar.exe', ['-a', '-cf', archivePath, '-C', stageDir, '.'], {
        stdio: 'inherit',
      });
    } else {
      execFileSync('tar', ['-czf', archivePath, '-C', stageDir, '.'], {
        stdio: 'inherit',
      });
    }

    const archiveBytes = statSync(archivePath).size;
    const archiveSha256 = sha256File(archivePath);
    const binarySha256 = sha256File(releaseBinary);
    const checksumsPath = join(artifactDir, 'SHA256SUMS');
    writeFileSync(
      checksumsPath,
      `${archiveSha256}  ${archiveName}\n${binarySha256}  ${exeName}\n`,
      'utf8',
    );
    const checksumLines = readFileSync(checksumsPath, 'utf8').trim().split('\n');
    assert.equal(checksumLines.length, 2);
    assert.equal(checksumLines[0], `${archiveSha256}  ${archiveName}`);

    if (process.platform === 'win32') {
      execFileSync('tar.exe', ['-xf', archivePath, '-C', extractDir], { stdio: 'inherit' });
    } else {
      execFileSync('tar', ['-xzf', archivePath, '-C', extractDir], { stdio: 'inherit' });
    }

    const extractedBinary = join(extractDir, 'bin', exeName);
    assert.equal(sha256File(extractedBinary), binarySha256);

    const pureNoNodeEnv = buildNoNodeEnv(smokeRoot, { allowHostProbe: false });
    const hostProbeNoNodeEnv = buildNoNodeEnv(smokeRoot, { allowHostProbe: true });

    // 1. Version, root help, and unknown root option rejection
    const versionRes = runSyncBinary(extractedBinary, ['--version'], smokeRoot, pureNoNodeEnv);
    assert.equal(versionRes.status, 0, versionRes.stderr);
    assert.equal(versionRes.stdout, `${version}\n`);

    const helpJsonRes = runSyncBinary(
      extractedBinary,
      ['--help', '--json'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(helpJsonRes.status, 0, helpJsonRes.stderr);
    const helpPayload = JSON.parse(helpJsonRes.stdout);
    for (const rootCommand of REQUIRED_CORE_COMMANDS) {
      assert.ok(
        Object.hasOwn(helpPayload.commands, rootCommand),
        `Missing core command in --help --json: ${rootCommand}`,
      );
    }
    for (const prefix of REQUIRED_RUNTIME_SUPPORT) {
      assert.ok(
        Array.isArray(helpPayload.runtimeSupport) &&
          helpPayload.runtimeSupport.some((entry) => String(entry).startsWith(prefix)),
        `Missing runtimeSupport entry in --help --json: ${prefix}`,
      );
    }
    for (const prefix of REQUIRED_PACKAGE_TOOLS) {
      assert.ok(
        Array.isArray(helpPayload.packageTools) &&
          helpPayload.packageTools.some((entry) => String(entry).startsWith(prefix)),
        `Missing packageTools entry in --help --json: ${prefix}`,
      );
    }
    assert.ok(helpPayload.commands.dataset.model.includes('build-resulting-process'));

    const unknownOptRes = runSyncBinary(
      extractedBinary,
      ['--definitely-unknown'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(unknownOptRes.status, 2);
    assert.equal(unknownOptRes.stdout, '');
    assert.equal(JSON.parse(unknownOptRes.stderr).error.code, 'UNKNOWN_ROOT_OPTION');

    // 2. Standalone runtime describe --json + independent digest verification
    const describeRes = runSyncBinary(
      extractedBinary,
      ['runtime', 'describe', '--json'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(describeRes.status, 0, describeRes.stderr);
    const descriptor = JSON.parse(describeRes.stdout);
    assert.equal(descriptor.schema, 'tiangong-lca.cli-runtime-descriptor.v1');
    assert.equal(descriptor.scope, 'cli-binary');
    assert.equal(descriptor.platform, platformTuple);
    assert.equal(descriptor.package.version, version);
    assert.equal(descriptor.node, undefined);
    assert.equal(descriptor.binary.bytes, binaryStat.size);
    assert.equal(descriptor.binary.sha256, binarySha256);
    assert.equal(
      descriptor.content_sha256,
      sha256Hex(Buffer.from(JSON.stringify(descriptor.files))),
    );

    // 3. Isolated doctor --json (standalone bundle without package.json) + --offline block
    const doctorRes = runSyncBinary(
      extractedBinary,
      ['doctor', '--json'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(doctorRes.status, 0, doctorRes.stderr || doctorRes.stdout);
    const doctorPayload = JSON.parse(doctorRes.stdout);
    assert.equal(doctorPayload.status, 'completed');
    assert.deepEqual(doctorPayload.warnings, []);
    assert.equal(doctorPayload.data.runtime.nodeVersion, 'native-rust');
    assert.ok(doctorPayload.replyTemplate && existsSync(doctorPayload.replyTemplate));

    const doctorOfflineRes = runSyncBinary(
      extractedBinary,
      ['doctor', '--online', '--offline', '--json'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(doctorOfflineRes.status, 69);
    assert.equal(JSON.parse(doctorOfflineRes.stdout).error.code, 'CLI_OFFLINE_NETWORK_BLOCKED');

    // 4. Native Rust pcr snapshot ensure --offline (Gate 3 3C)
    const pcrRes = runSyncBinary(
      extractedBinary,
      [
        'pcr',
        'snapshot',
        'ensure',
        '--offline',
        '--task-dir',
        join(smokeRoot, 'pcr-task'),
        '--cache-dir',
        join(smokeRoot, 'pcr-cache'),
        '--json',
      ],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(pcrRes.status, 2);
    assert.equal(JSON.parse(pcrRes.stderr).error.code, 'PCR_SNAPSHOT_OFFLINE_MISSING');

    // 5. Native Rust study-contract v6, public rules, classification, and HTML report
    const studySchemaRes = runSyncBinary(
      extractedBinary,
      ['study', 'schema', 'request', '--api-version', '6', '--offline', '--json'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(studySchemaRes.status, 0, studySchemaRes.stderr);
    assert.ok(JSON.parse(studySchemaRes.stdout).$schema);

    const contractRes = runSyncBinary(
      extractedBinary,
      ['dataset', 'process', 'contract', '--include', 'ruleset', '--offline', '--json'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(contractRes.status, 0, contractRes.stderr || contractRes.stdout);
    assert.equal(JSON.parse(contractRes.stdout).status, 'completed');

    const classRes = runSyncBinary(
      extractedBinary,
      ['dataset', 'classification', 'children', '--type', 'process', '--offline', '--json'],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(classRes.status, 0, classRes.stderr || classRes.stdout);
    assert.equal(JSON.parse(classRes.stdout).status, 'completed');

    const reportOut = join(smokeRoot, 'standalone-report.html');
    const reportRes = runSyncBinary(
      extractedBinary,
      [
        'report',
        'render',
        '--input',
        join(extractDir, 'assets', 'report', 'example.json'),
        '--output',
        reportOut,
        '--offline',
        '--json',
      ],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(reportRes.status, 0, reportRes.stderr || reportRes.stdout);
    const renderedHtml = readFileSync(reportOut, 'utf8');
    assert.ok(renderedHtml.includes('data:image/svg+xml;base64,'));
    assert.ok(renderedHtml.includes('data:image/webp;base64,'));

    // 6. Offline SQLite library import / search / inspect / export-lci
    const libraryInputDir = join(smokeRoot, 'tidas-input');
    const libraryDir = join(smokeRoot, 'library-store');
    const exportFile = join(smokeRoot, 'exported-lci.json');
    const processId = createSampleLibraryProcessFixture(libraryInputDir);
    const mockTidasBin = createZeroNodeMockTidas(smokeRoot, libraryInputDir);
    const libImport = runSyncBinary(
      extractedBinary,
      [
        'library',
        'import',
        '--input',
        libraryInputDir,
        '--library-dir',
        libraryDir,
        '--name',
        'standalone-smoke',
        '--license',
        'CC-BY-4.0',
        '--allow-export',
        '--tidas-bin',
        mockTidasBin,
        '--offline',
        '--json',
      ],
      smokeRoot,
      process.platform === 'win32' ? hostProbeNoNodeEnv : pureNoNodeEnv,
    );
    assert.equal(libImport.status, 0, libImport.stderr || libImport.stdout);
    assert.equal(JSON.parse(libImport.stdout).data.library.processCount, 1);

    const libSearch = runSyncBinary(
      extractedBinary,
      [
        'library',
        'search',
        '--library-dir',
        libraryDir,
        '--query',
        'electricity',
        '--offline',
        '--json',
      ],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(libSearch.status, 0, libSearch.stderr || libSearch.stdout);
    assert.equal(JSON.parse(libSearch.stdout).data.items[0].processId, processId);

    const libInspect = runSyncBinary(
      extractedBinary,
      [
        'library',
        'inspect',
        '--library-dir',
        libraryDir,
        '--process-id',
        processId,
        '--offline',
        '--json',
      ],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(libInspect.status, 0, libInspect.stderr || libInspect.stdout);

    const libExport = runSyncBinary(
      extractedBinary,
      [
        'library',
        'export-lci',
        '--library-dir',
        libraryDir,
        '--process-id',
        processId,
        '--output',
        exportFile,
        '--offline',
        '--json',
      ],
      smokeRoot,
      pureNoNodeEnv,
    );
    assert.equal(libExport.status, 0, libExport.stderr || libExport.stdout);
    assert.equal(existsSync(exportFile), true);

    // 7. Corrupted asset & manifest digest mismatch refusals
    const badManifest = join(smokeRoot, 'bad-manifest.json');
    const untouchedCache = join(smokeRoot, 'untouched-runtime-cache');
    writeFileSync(badManifest, '{"schema":"tiangong-lca.runtime-manifest.v1"}\n', 'utf8');
    const badRuntimeRes = runSyncBinary(
      extractedBinary,
      [
        'runtime',
        'status',
        '--manifest',
        badManifest,
        '--manifest-sha256',
        '0'.repeat(64),
        '--cache-dir',
        untouchedCache,
        '--json',
      ],
      smokeRoot,
      hostProbeNoNodeEnv,
    );
    assert.equal(badRuntimeRes.status, 69);
    assert.equal(JSON.parse(badRuntimeRes.stderr).error.code, 'RUNTIME_MANIFEST_INTEGRITY');
    assert.equal(existsSync(untouchedCache), false);

    const rulesPath = join(extractDir, 'assets', 'tidas-public-rules', 'public-rules.v1.json');
    const originalRules = readFileSync(rulesPath);
    writeFileSync(rulesPath, Buffer.concat([originalRules, Buffer.from(' ')]));
    try {
      const tamperedRulesRes = runSyncBinary(
        extractedBinary,
        ['dataset', 'process', 'contract', '--include', 'ruleset', '--offline', '--json'],
        smokeRoot,
        pureNoNodeEnv,
      );
      assert.notEqual(tamperedRulesRes.status, 0);
      assert.equal(JSON.parse(tamperedRulesRes.stdout).error.code, 'PUBLIC_RULES_SOURCE_INVALID');
    } finally {
      writeFileSync(rulesPath, originalRules);
    }

    // 8. Interruption & unknown-outcome recovery without replay (zero-Node child env)
    await verifyLoopbackInterruptionRecovery(extractedBinary, smokeRoot, pureNoNodeEnv);

    process.stdout.write(
      `${JSON.stringify({
        ok: true,
        platform: platformTuple,
        version,
        archive: archiveName,
        binaryBytes: binaryStat.size,
        archiveBytes,
        binarySha256,
        archiveSha256,
        stagedFileCount: stagedFiles.length,
        checksPassed: 8,
      })}\n`,
    );
  } finally {
    rmSync(workRoot, { recursive: true, force: true });
  }
}

main().catch((error) => {
  process.stderr.write(
    `${error instanceof Error ? (error.stack ?? error.message) : String(error)}\n`,
  );
  process.exit(1);
});
