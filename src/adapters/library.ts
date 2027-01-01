import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type {
  DatasetImportLcaReport,
  RunDatasetImportLcaConvertOptions,
} from '../lib/dataset/import-lca.js';
import {
  buildLibraryLciArtifact,
  buildTidasFlowContext,
  extractFlowPropertyUnitGroupRef,
  inspectLibraryProcess,
  loadTidasProcessesFromDir,
  parseTidasProcessDocument,
  searchLibraryProcesses,
  upsertLibraryProcesses,
  type IndexedProcess,
  type LibraryInspectResult,
  type LibraryRecordSummary,
  type LibrarySearchHit,
} from '../lib/library/store.js';
import { assertOnlineFetch, type FetchLike } from '../lib/transport/http.js';
import { writeCommandOutput } from '../shared/command-files.js';
import { CommandInputError } from '../shared/command-result.js';
import { CliError } from '../shared/errors.js';
import { loadModule } from '../shared/lazy-import.js';

export type LibraryImportInput = {
  inputPath: string;
  libraryDir: string;
  name?: string;
  license?: string;
  allowExport: boolean;
  fromFormat?: string;
  tidasBin?: string;
};

export type LibraryImportOutput = {
  libraryDir: string;
  databasePath: string;
  manifestPath: string;
  library: LibraryRecordSummary & { exchangeCount: number };
  tidasVersion: string;
  importStatus: string;
};

export type LibrarySearchInput = {
  libraryDir: string;
  query: string;
  location?: string;
  limit: number;
};

export type LibraryInspectInput = {
  libraryDir: string;
  processId: string;
  version?: string;
};

export type LibraryExportLciInput = {
  libraryDir: string;
  processId: string;
  version?: string;
  outputPath: string;
  force: boolean;
};

export type LibraryExportLciOutput = {
  outputPath: string;
  processId: string;
  version: string;
  libraryId: string;
  license: string;
  referenceFlowId: string;
  referenceAmount: number;
  referenceUnit: string | null;
  nonzeroCount: number;
  skippedNonElementaryCount: number;
  unitResolutionComplete: boolean;
  artifact: { path: string; purpose: string; bytes: number };
};

export type LibraryPullTiangongInput = {
  outputDir: string;
  processIds: string[];
  version?: string;
  name?: string;
};

export type LibraryPullTiangongOutput = {
  outputDir: string;
  databasePath: string;
  manifestPath: string;
  environment: string;
  library: LibraryRecordSummary & { exchangeCount: number };
  fetchedProcesses: Array<{ id: string; version: string }>;
};

export type LibraryPorts = {
  importLibrary(input: LibraryImportInput): Promise<LibraryImportOutput>;
  searchLibrary(input: LibrarySearchInput): LibrarySearchHit[];
  inspectLibrary(input: LibraryInspectInput): LibraryInspectResult;
  exportLibraryLci(input: LibraryExportLciInput): LibraryExportLciOutput;
  pullTiangongLibrary(input: LibraryPullTiangongInput): Promise<LibraryPullTiangongOutput>;
};

function mapStoreError(error: unknown): never {
  if (error instanceof CliError && error.code !== 'CLI_OFFLINE_NETWORK_BLOCKED') {
    throw new CommandInputError(error.code, error.message);
  }
  throw error;
}

export function createLibraryPorts(deps: {
  env: NodeJS.ProcessEnv;
  fetchImpl: FetchLike;
  convertLca: (
    options: RunDatasetImportLcaConvertOptions,
  ) => Promise<DatasetImportLcaReport> | DatasetImportLcaReport;
}): LibraryPorts {
  return {
    async importLibrary(input) {
      const stagingDir = mkdtempSync(path.join(os.tmpdir(), 'tiangong-library-import-'));
      try {
        const convertOutputDir = path.join(stagingDir, 'converted');
        const report = await deps.convertLca({
          inputPath: input.inputPath,
          outputDir: convertOutputDir,
          fromFormat: input.fromFormat,
          target: 'tidas',
          processBundles: false,
          tidasBin: input.tidasBin,
          env: deps.env,
        });
        if (!report.files.tidas_dir) {
          throw new CommandInputError(
            'LIBRARY_IMPORT_INCOMPLETE',
            `TIDAS import finished with status '${report.status}' without a complete tidas output directory.`,
          );
        }
        const defaultName = path.basename(
          path.resolve(input.inputPath),
          path.extname(input.inputPath),
        );
        const processes = loadTidasProcessesFromDir(report.files.tidas_dir);
        const indexed = upsertLibraryProcesses(
          input.libraryDir,
          {
            name: input.name ?? (defaultName || 'imported-library'),
            sourceFormat: report.from_format,
            license: input.license ?? 'unspecified',
            allowExport: input.allowExport,
          },
          processes,
        );
        return {
          ...indexed,
          tidasVersion: report.tidas.version,
          importStatus: report.status,
        };
      } catch (error) {
        mapStoreError(error);
      } finally {
        rmSync(stagingDir, { recursive: true, force: true });
      }
    },

    searchLibrary(input) {
      try {
        return searchLibraryProcesses(input.libraryDir, {
          query: input.query,
          location: input.location,
          limit: input.limit,
        });
      } catch (error) {
        mapStoreError(error);
      }
    },

    inspectLibrary(input) {
      try {
        return inspectLibraryProcess(input.libraryDir, {
          processId: input.processId,
          version: input.version,
        });
      } catch (error) {
        mapStoreError(error);
      }
    },

    exportLibraryLci(input) {
      try {
        const built = buildLibraryLciArtifact(input.libraryDir, {
          processId: input.processId,
          version: input.version,
        });
        const artifact = writeCommandOutput(input.outputPath, built.artifact, input.force);
        return {
          outputPath: artifact.path,
          ...built.summary,
          artifact,
        };
      } catch (error) {
        mapStoreError(error);
      }
    },

    async pullTiangongLibrary(input) {
      assertOnlineFetch(deps.fetchImpl);
      const { datasetReader } = await loadModule<typeof import('./dataset-read.js')>(
        './dataset-read.js',
        import.meta.url,
      );
      const readDataset = datasetReader(deps.env, deps.fetchImpl);
      const fetchedContents: Array<Record<string, unknown>> = [];
      const fetchedProcesses: Array<{ id: string; version: string }> = [];
      let environment = '';

      for (const processId of input.processIds) {
        const page = await readDataset('process', {
          id: processId,
          version: input.version ?? 'latest',
          state: 100,
          limit: 1,
          offset: 0,
          includeContent: true,
        });
        environment = page.environment;
        if (page.records.length !== 1) {
          throw new CommandInputError(
            'LIBRARY_PROCESS_NOT_FOUND',
            `Public TianGong process ${processId} was not found.`,
          );
        }
        const record = page.records[0]!;
        fetchedContents.push(record.content);
        fetchedProcesses.push({ id: record.id, version: record.version });
      }

      const fetchPublicExact = async (
        type: 'flow' | 'flowproperty' | 'unitgroup',
        refs: Iterable<{ id: string; version: string }>,
      ): Promise<Array<Record<string, unknown>>> => {
        const docs: Array<Record<string, unknown>> = [];
        const seen = new Set<string>();
        for (const ref of refs) {
          if (!ref.id || !ref.version) continue;
          const key = `${ref.id}@${ref.version}`;
          if (seen.has(key)) continue;
          seen.add(key);
          const page = await readDataset(type, {
            id: ref.id,
            version: ref.version,
            state: 100,
            limit: 1,
            offset: 0,
            includeContent: true,
          });
          if (page.records.length === 1) docs.push(page.records[0]!.content);
        }
        return docs;
      };

      const flowRefs = fetchedContents.flatMap((content) =>
        parseTidasProcessDocument(content).exchanges.map((exchange) => ({
          id: exchange.flowId,
          version: exchange.flowVersion,
        })),
      );
      const flows = await fetchPublicExact('flow', flowRefs);
      const flowPropertyRefs = [
        ...buildTidasFlowContext({ flows, flowProperties: [], unitGroups: [] }).values(),
      ].map((ctx) => ({ id: ctx.flowPropertyId, version: ctx.flowPropertyVersion }));
      const flowProperties = await fetchPublicExact('flowproperty', flowPropertyRefs);
      const unitGroupRefs = flowProperties
        .map(extractFlowPropertyUnitGroupRef)
        .filter((ref): ref is { id: string; version: string } => ref !== null);
      const unitGroups = await fetchPublicExact('unitgroup', unitGroupRefs);
      const flowContext = buildTidasFlowContext({ flows, flowProperties, unitGroups });
      const parsedProcesses: IndexedProcess[] = fetchedContents.map((content) =>
        parseTidasProcessDocument(content, flowContext),
      );

      try {
        const indexed = upsertLibraryProcesses(
          input.outputDir,
          {
            name: input.name ?? 'tiangong-public',
            sourceFormat: 'tiangong-public',
            license: 'public-tiangong',
            allowExport: true,
          },
          parsedProcesses,
        );
        return {
          outputDir: indexed.libraryDir,
          databasePath: indexed.databasePath,
          manifestPath: indexed.manifestPath,
          environment,
          library: indexed.library,
          fetchedProcesses,
        };
      } catch (error) {
        mapStoreError(error);
      }
    },
  };
}
