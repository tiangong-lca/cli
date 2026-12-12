import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { createBusinessBackend } from './cli-business-backend.js';
import {
  businessActor,
  businessEdit,
  businessFixture,
  businessIdentity,
  supportWritableTypes,
} from './cli-business-fixtures.js';

type Json = Record<string, unknown>;

export async function assertInstalledSupportBusiness(
  installedPackageRoot: string,
  consumerRoot: string,
) {
  const rootDirectory = path.join(consumerRoot, 'support-business');
  mkdirSync(rootDirectory, { mode: 0o700 });
  const bin = path.join(installedPackageRoot, 'bin', 'tiangong-lca.js');
  const resolvedInstalledRoot = realpathSync(installedPackageRoot);

  await Promise.all(
    supportWritableTypes.map(async (type) => {
      const directory = path.join(rootDirectory, type);
      mkdirSync(directory, { mode: 0o700 });
      const home = path.join(directory, 'private-home');
      mkdirSync(home, { mode: 0o700 });
      const backend = createBusinessBackend();
      const service = await backend.start();
      let counter = 0;
      const jsonFile = (value: unknown) => {
        const file = path.join(directory, `${counter++}.json`);
        writeFileSync(file, JSON.stringify(value));
        return file;
      };
      const invoke = async (args: string[], expectedExit = 0) => {
        const child = spawn(process.execPath, [bin, ...args, '--json'], {
          cwd: directory,
          env: {
            PATH: process.env.PATH,
            SystemRoot: process.env.SystemRoot,
            WINDIR: process.env.WINDIR,
            TMPDIR: process.env.TMPDIR,
            HOME: home,
            USERPROFILE: home,
            TIANGONG_LCA_API_BASE_URL: `${service.origin}/functions/v1`,
            TIANGONG_LCA_SUPABASE_PUBLISHABLE_KEY: 'sb-publishable-fixture',
            TIANGONG_LCA_AUTH_MODE: 'access-token',
            TIANGONG_LCA_ACCESS_TOKEN: 'submitter-token',
          },
          stdio: ['ignore', 'pipe', 'pipe'],
          timeout: 30_000,
        });
        let stdout = '';
        let stderr = '';
        child.stdout.on('data', (chunk) => {
          stdout += String(chunk);
        });
        child.stderr.on('data', (chunk) => {
          stderr += String(chunk);
        });
        const exitCode = await new Promise<number | null>((resolve, reject) => {
          child.on('error', reject);
          child.on('close', resolve);
        });
        assert.equal(
          exitCode,
          expectedExit,
          `${args.join(' ')}\nstdout:${stdout}\nstderr:${stderr}`,
        );
        const value = JSON.parse(stdout) as Json;
        if (typeof value.replyTemplate === 'string') {
          assert.ok(
            realpathSync(value.replyTemplate).startsWith(resolvedInstalledRoot),
            `template must come from installed package: ${value.replyTemplate}`,
          );
        }
        return value;
      };

      try {
        const content = businessFixture(type);
        const identity = businessIdentity(type, content);
        const binding = (requestId: string) => ({
          ...identity,
          requestId,
          expectedActor: businessActor,
          expectedEnvironment: service.origin,
        });

        const preview = await invoke([
          'dataset',
          type,
          'create',
          '--input',
          jsonFile({ ...binding(`${type}-preview`), content }),
          '--dry-run',
        ]);
        assert.equal(preview.outcome, 'preview_completed');
        assert.equal(backend.calls.filter((c) => c.path.startsWith('/functions/')).length, 0);

        const creation = { ...binding(`${type}-create`), content };
        const created = await invoke(['dataset', type, 'create', '--input', jsonFile(creation)]);
        assert.equal(created.outcome, 'dataset_written');
        const duplicate = await invoke(['dataset', type, 'create', '--input', jsonFile(creation)]);
        assert.equal(duplicate.outcome, 'original_result_returned');
        assert.equal(backend.calls.filter((c) => c.path.startsWith('/functions/')).length, 1);

        const read = await invoke([
          'dataset',
          type,
          'get',
          '--id',
          identity.id,
          '--version',
          identity.version,
        ]);
        assert.deepEqual((read.data as Json).content, content);

        const edited = businessEdit(type, content, 'Installed package edit');
        const saved = await invoke([
          'dataset',
          type,
          'save',
          '--input',
          jsonFile({ ...binding(`${type}-save`), content: edited, expectedContent: content }),
        ]);
        assert.equal(saved.outcome, 'dataset_written');

        const readAfterSave = await invoke([
          'dataset',
          type,
          'get',
          '--id',
          identity.id,
          '--version',
          identity.version,
        ]);
        assert.deepEqual((readAfterSave.data as Json).content, edited);

        const stale = await invoke(
          [
            'dataset',
            type,
            'save',
            '--input',
            jsonFile({ ...binding(`${type}-stale`), content, expectedContent: content }),
          ],
          1,
        );
        assert.equal((stale.error as Json).code, 'SAVE_CONFLICT');
        assert.equal(backend.calls.filter((c) => c.path.startsWith('/functions/')).length, 2);

        const deleted = await invoke([
          'dataset',
          type,
          'delete',
          '--input',
          jsonFile({ ...binding(`${type}-delete`), expectedContent: edited }),
        ]);
        assert.equal(deleted.outcome, 'dataset_deleted');
        assert.equal(backend.rows.size, 0);

        if (type === 'unitgroup') {
          const lciaRejected = await invoke(['dataset', 'lciamethod', 'create'], 2);
          assert.equal((lciaRejected.error as Json).code, 'CAPABILITY_UNSUPPORTED');
        }
      } finally {
        await service.close();
      }
    }),
  );
}
