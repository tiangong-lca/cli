import { DatabaseSync } from 'node:sqlite';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { CliError } from '../../shared/errors.js';
import {
  parseFiniteNumber,
  UNRESOLVED_FLOW_TYPE,
  type IndexedExchange,
  type IndexedProcess,
  type JsonRecord,
} from './tidas-parse.js';

export {
  buildTidasFlowContext,
  extractFlowPropertyUnitGroupRef,
  loadTidasFlowContext,
  loadTidasProcessesFromDir,
  parseTidasProcessDocument,
  UNRESOLVED_FLOW_TYPE,
  type FlowUnitContext,
  type IndexedExchange,
  type IndexedProcess,
} from './tidas-parse.js';

export type LibraryMetadataInput = {
  name: string;
  sourceFormat: string;
  license: string;
  allowExport: boolean;
  importedAt?: string;
};

export type LibraryRecordSummary = {
  id: string;
  name: string;
  sourceFormat: string;
  license: string;
  allowExport: boolean;
  processCount: number;
  importedAt: string;
};

export type LibrarySearchHit = {
  processId: string;
  version: string;
  libraryId: string;
  libraryName: string;
  license: string;
  allowExport: boolean;
  name: string;
  nameZh: string;
  location: string;
  referenceYear: number | null;
  referenceFlowName: string;
  referenceAmount: number | null;
  referenceUnit: string;
  typeOfDataset: string;
  matchSource: 'fts' | 'trigram' | 'substring';
};

export type LibraryInspectResult = {
  library: LibraryRecordSummary;
  process: Omit<IndexedProcess, 'exchanges'>;
  exchanges: IndexedExchange[];
};

const CJK_PATTERN = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;

const SCHEMA_SQL = `
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS libraries (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  source_format TEXT NOT NULL,
  license TEXT NOT NULL,
  allow_export INTEGER NOT NULL DEFAULT 0,
  process_count INTEGER NOT NULL DEFAULT 0,
  imported_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS processes (
  rowid INTEGER PRIMARY KEY AUTOINCREMENT,
  process_id TEXT NOT NULL,
  version TEXT NOT NULL,
  library_id TEXT NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  name_zh TEXT NOT NULL DEFAULT '',
  location TEXT NOT NULL DEFAULT '',
  reference_year INTEGER,
  reference_flow_id TEXT NOT NULL DEFAULT '',
  reference_flow_version TEXT NOT NULL DEFAULT '',
  reference_flow_name TEXT NOT NULL DEFAULT '',
  reference_direction TEXT NOT NULL DEFAULT '',
  reference_amount REAL,
  reference_unit TEXT NOT NULL DEFAULT '',
  reference_flow_property_id TEXT NOT NULL DEFAULT '',
  reference_flow_property_version TEXT NOT NULL DEFAULT '',
  reference_unit_group_id TEXT NOT NULL DEFAULT '',
  reference_unit_group_version TEXT NOT NULL DEFAULT '',
  reference_unit_internal_id TEXT NOT NULL DEFAULT '0',
  type_of_dataset TEXT NOT NULL DEFAULT '',
  classification TEXT NOT NULL DEFAULT '',
  general_comment TEXT NOT NULL DEFAULT '',
  UNIQUE(library_id, process_id, version)
);

CREATE TABLE IF NOT EXISTS exchanges (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  process_rowid INTEGER NOT NULL REFERENCES processes(rowid) ON DELETE CASCADE,
  internal_id TEXT NOT NULL,
  flow_id TEXT NOT NULL,
  flow_version TEXT NOT NULL,
  flow_name TEXT NOT NULL DEFAULT '',
  flow_type TEXT NOT NULL DEFAULT 'Unresolved',
  direction TEXT NOT NULL,
  mean_amount REAL,
  resulting_amount REAL,
  unit_name TEXT NOT NULL DEFAULT '',
  flow_property_id TEXT NOT NULL DEFAULT '',
  flow_property_version TEXT NOT NULL DEFAULT '',
  unit_group_id TEXT NOT NULL DEFAULT '',
  unit_group_version TEXT NOT NULL DEFAULT '',
  unit_internal_id TEXT NOT NULL DEFAULT '0',
  location TEXT NOT NULL DEFAULT '',
  is_reference INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_processes_id_version ON processes(process_id, version);
CREATE INDEX IF NOT EXISTS idx_processes_location ON processes(location);
CREATE INDEX IF NOT EXISTS idx_exchanges_process_rowid ON exchanges(process_rowid);

CREATE VIRTUAL TABLE IF NOT EXISTS processes_fts USING fts5(
  name,
  name_zh,
  location,
  reference_flow_name,
  classification,
  general_comment,
  content='processes',
  content_rowid='rowid',
  tokenize='unicode61'
);

CREATE VIRTUAL TABLE IF NOT EXISTS processes_trigram USING fts5(
  name,
  name_zh,
  location,
  reference_flow_name,
  classification,
  general_comment,
  content='processes',
  content_rowid='rowid',
  tokenize='trigram'
);

CREATE TRIGGER IF NOT EXISTS processes_ai AFTER INSERT ON processes BEGIN
  INSERT INTO processes_fts(rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES (new.rowid, new.name, new.name_zh, new.location, new.reference_flow_name, new.classification, new.general_comment);
  INSERT INTO processes_trigram(rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES (new.rowid, new.name, new.name_zh, new.location, new.reference_flow_name, new.classification, new.general_comment);
END;

CREATE TRIGGER IF NOT EXISTS processes_ad AFTER DELETE ON processes BEGIN
  INSERT INTO processes_fts(processes_fts, rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES ('delete', old.rowid, old.name, old.name_zh, old.location, old.reference_flow_name, old.classification, old.general_comment);
  INSERT INTO processes_trigram(processes_trigram, rowid, name, name_zh, location, reference_flow_name, classification, general_comment)
  VALUES ('delete', old.rowid, old.name, old.name_zh, old.location, old.reference_flow_name, old.classification, old.general_comment);
END;
`;

function writeManifestAtomic(
  libraryDir: string,
  libraries: LibraryRecordSummary[],
  updatedAt: string,
): string {
  const manifestPath = path.join(libraryDir, 'manifest.json');
  const tempPath = `${manifestPath}.${randomUUID()}.tmp`;
  const payload = `${JSON.stringify(
    {
      schemaVersion: 1,
      database: 'library.sqlite',
      updatedAt,
      libraries,
    },
    null,
    2,
  )}\n`;
  try {
    writeFileSync(tempPath, payload, { encoding: 'utf8', flag: 'wx', mode: 0o600, flush: true });
    renameSync(tempPath, manifestPath);
  } finally {
    rmSync(tempPath, { force: true });
  }
  return manifestPath;
}

export function upsertLibraryProcesses(
  libraryDirInput: string,
  metadata: LibraryMetadataInput,
  processes: readonly IndexedProcess[],
): {
  libraryDir: string;
  databasePath: string;
  manifestPath: string;
  library: LibraryRecordSummary & { exchangeCount: number };
} {
  const libraryDir = path.resolve(libraryDirInput);
  mkdirSync(libraryDir, { recursive: true });
  const databasePath = path.join(libraryDir, 'library.sqlite');
  const importedAt = metadata.importedAt ?? new Date().toISOString();
  const libraryId = createHash('sha256')
    .update(`${metadata.name}\0${metadata.sourceFormat}`)
    .digest('hex')
    .slice(0, 16);

  const db = new DatabaseSync(databasePath);
  let exchangeCount = 0;
  let allLibraries: LibraryRecordSummary[] = [];
  try {
    db.exec(SCHEMA_SQL);
    db.exec('BEGIN');
    db.prepare('DELETE FROM processes WHERE library_id = ?').run(libraryId);
    db.prepare('DELETE FROM libraries WHERE id = ?').run(libraryId);
    db.prepare(
      `INSERT INTO libraries (id, name, source_format, license, allow_export, process_count, imported_at)
       VALUES (?, ?, ?, ?, ?, ?, ?)`,
    ).run(
      libraryId,
      metadata.name,
      metadata.sourceFormat,
      metadata.license,
      metadata.allowExport ? 1 : 0,
      processes.length,
      importedAt,
    );

    const insertProcess = db.prepare(
      `INSERT INTO processes (
        process_id, version, library_id, name, name_zh, location, reference_year,
        reference_flow_id, reference_flow_version, reference_flow_name, reference_direction,
        reference_amount, reference_unit, reference_flow_property_id, reference_flow_property_version,
        reference_unit_group_id, reference_unit_group_version, reference_unit_internal_id,
        type_of_dataset, classification, general_comment
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    );
    const insertExchange = db.prepare(
      `INSERT INTO exchanges (
        process_rowid, internal_id, flow_id, flow_version, flow_name, flow_type,
        direction, mean_amount, resulting_amount, unit_name, flow_property_id,
        flow_property_version, unit_group_id, unit_group_version, unit_internal_id,
        location, is_reference
      ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    );

    for (const proc of processes) {
      const inserted = insertProcess.run(
        proc.processId,
        proc.version,
        libraryId,
        proc.name,
        proc.nameZh,
        proc.location,
        proc.referenceYear,
        proc.referenceFlowId,
        proc.referenceFlowVersion,
        proc.referenceFlowName,
        proc.referenceDirection,
        proc.referenceAmount,
        proc.referenceUnit,
        proc.referenceFlowPropertyId,
        proc.referenceFlowPropertyVersion,
        proc.referenceUnitGroupId,
        proc.referenceUnitGroupVersion,
        proc.referenceUnitInternalId,
        proc.typeOfDataset,
        proc.classification,
        proc.generalComment,
      );
      const processRowid = Number(inserted.lastInsertRowid);
      for (const exchange of proc.exchanges) {
        insertExchange.run(
          processRowid,
          exchange.internalId,
          exchange.flowId,
          exchange.flowVersion,
          exchange.flowName,
          exchange.flowType,
          exchange.direction,
          exchange.meanAmount,
          exchange.resultingAmount,
          exchange.unitName,
          exchange.flowPropertyId,
          exchange.flowPropertyVersion,
          exchange.unitGroupId,
          exchange.unitGroupVersion,
          exchange.unitInternalId,
          exchange.location,
          exchange.isReference ? 1 : 0,
        );
        exchangeCount += 1;
      }
    }
    db.exec('COMMIT');

    const libraryRows = db
      .prepare(
        `SELECT id, name, source_format, license, allow_export, process_count, imported_at
         FROM libraries ORDER BY imported_at ASC, id ASC`,
      )
      .all() as Array<Record<string, unknown>>;
    allLibraries = libraryRows.map((row) => ({
      id: String(row.id),
      name: String(row.name),
      sourceFormat: String(row.source_format),
      license: String(row.license),
      allowExport: Number(row.allow_export) === 1,
      processCount: Number(row.process_count),
      importedAt: String(row.imported_at),
    }));
    db.exec('PRAGMA wal_checkpoint(TRUNCATE)');
  } finally {
    db.close();
  }

  const manifestPath = writeManifestAtomic(libraryDir, allLibraries, importedAt);
  return {
    libraryDir,
    databasePath,
    manifestPath,
    library: {
      id: libraryId,
      name: metadata.name,
      sourceFormat: metadata.sourceFormat,
      license: metadata.license,
      allowExport: metadata.allowExport,
      processCount: processes.length,
      exchangeCount,
      importedAt,
    },
  };
}

function openReadOnlyLibraryDb(libraryDirInput: string): DatabaseSync {
  const dbPath = path.join(path.resolve(libraryDirInput), 'library.sqlite');
  if (!existsSync(dbPath)) {
    throw new CliError(`Library database not found: ${dbPath}`, {
      code: 'LIBRARY_NOT_FOUND',
      exitCode: 1,
    });
  }
  return new DatabaseSync(dbPath, { readOnly: true });
}

function quoteFtsToken(token: string): string {
  return `"${token.replaceAll('"', '""')}"`;
}

function rowToSearchHit(
  row: Record<string, unknown>,
  matchSource: 'fts' | 'trigram' | 'substring',
): LibrarySearchHit {
  return {
    processId: String(row.process_id),
    version: String(row.version),
    libraryId: String(row.library_id),
    libraryName: String(row.library_name),
    license: String(row.license),
    allowExport: Number(row.allow_export) === 1,
    name: String(row.name),
    nameZh: String(row.name_zh),
    location: String(row.location),
    referenceYear: row.reference_year === null ? null : Number(row.reference_year),
    referenceFlowName: String(row.reference_flow_name),
    referenceAmount: parseFiniteNumber(row.reference_amount),
    referenceUnit: String(row.reference_unit),
    typeOfDataset: String(row.type_of_dataset),
    matchSource,
  };
}

export function searchLibraryProcesses(
  libraryDirInput: string,
  options: { query: string; location?: string; limit: number },
): LibrarySearchHit[] {
  const trimmed = options.query.trim();
  const location = options.location?.trim() ?? '';
  const db = openReadOnlyLibraryDb(libraryDirInput);
  try {
    const seen = new Set<number>();
    const results: LibrarySearchHit[] = [];
    const locationClause = location ? ' AND lower(p.location) = lower(?)' : '';
    const locationParams = location ? [location] : [];
    const baseSelect = `
      SELECT p.rowid AS row_id, p.process_id, p.version, p.library_id, l.name AS library_name,
             l.license, l.allow_export, p.name, p.name_zh, p.location, p.reference_year,
             p.reference_flow_name, p.reference_amount, p.reference_unit, p.type_of_dataset
      FROM processes p
      JOIN libraries l ON l.id = p.library_id
    `;

    const collect = (
      rows: Array<Record<string, unknown>>,
      source: 'fts' | 'trigram' | 'substring',
    ) => {
      for (const row of rows) {
        const rowId = Number(row.row_id);
        if (seen.has(rowId)) continue;
        seen.add(rowId);
        results.push(rowToSearchHit(row, source));
        if (results.length >= options.limit) return;
      }
    };

    const tokens = trimmed.split(/\s+/u).filter(Boolean);
    const ftsQuery = tokens.map(quoteFtsToken).join(' ');
    const ftsRows = db
      .prepare(
        `${baseSelect}
         JOIN processes_fts ON processes_fts.rowid = p.rowid
         WHERE processes_fts MATCH ?${locationClause}
         ORDER BY bm25(processes_fts) ASC, p.process_id ASC
         LIMIT ?`,
      )
      .all(ftsQuery, ...locationParams, options.limit) as Array<Record<string, unknown>>;
    collect(ftsRows, 'fts');

    const codePointLength = Array.from(trimmed).length;
    if (results.length < options.limit && codePointLength >= 3) {
      const trigramRows = db
        .prepare(
          `${baseSelect}
           JOIN processes_trigram ON processes_trigram.rowid = p.rowid
           WHERE processes_trigram MATCH ?${locationClause}
           ORDER BY bm25(processes_trigram) ASC, p.process_id ASC
           LIMIT ?`,
        )
        .all(quoteFtsToken(trimmed), ...locationParams, options.limit) as Array<
        Record<string, unknown>
      >;
      collect(trigramRows, 'trigram');
    }

    const needsCjkFallback = CJK_PATTERN.test(trimmed) && codePointLength < 3;
    if (results.length < options.limit && (needsCjkFallback || results.length === 0)) {
      const substringRows = db
        .prepare(
          `${baseSelect}
           WHERE INSTR(
             lower(p.name || ' ' || p.name_zh || ' ' || p.reference_flow_name || ' ' || p.classification || ' ' || p.general_comment),
             lower(?)
           ) > 0${locationClause}
           ORDER BY p.process_id ASC, p.version ASC
           LIMIT ?`,
        )
        .all(trimmed, ...locationParams, options.limit) as Array<Record<string, unknown>>;
      collect(substringRows, 'substring');
    }

    return results;
  } finally {
    db.close();
  }
}

export function inspectLibraryProcess(
  libraryDirInput: string,
  options: { processId: string; version?: string },
): LibraryInspectResult {
  const db = openReadOnlyLibraryDb(libraryDirInput);
  try {
    const query = options.version
      ? `SELECT p.rowid AS row_id, p.*, l.name AS library_name, l.source_format, l.license,
                l.allow_export, l.process_count, l.imported_at
         FROM processes p
         JOIN libraries l ON l.id = p.library_id
         WHERE p.process_id = ? AND p.version = ?`
      : `SELECT p.rowid AS row_id, p.*, l.name AS library_name, l.source_format, l.license,
                l.allow_export, l.process_count, l.imported_at
         FROM processes p
         JOIN libraries l ON l.id = p.library_id
         WHERE p.process_id = ?`;
    const rows = (
      options.version
        ? db.prepare(query).all(options.processId, options.version)
        : db.prepare(query).all(options.processId)
    ) as Array<Record<string, unknown>>;

    if (rows.length === 0) {
      throw new CliError(`Process ${options.processId} was not found in the local library.`, {
        code: 'LIBRARY_PROCESS_NOT_FOUND',
        exitCode: 1,
      });
    }
    if (rows.length > 1) {
      throw new CliError(
        `Multiple versions match process ${options.processId}. Specify --version to disambiguate.`,
        {
          code: 'LIBRARY_PROCESS_AMBIGUOUS',
          exitCode: 1,
        },
      );
    }

    const row = rows[0]!;
    const exchangeRows = db
      .prepare(
        `SELECT internal_id, flow_id, flow_version, flow_name, flow_type, direction,
                mean_amount, resulting_amount, unit_name, flow_property_id,
                flow_property_version, unit_group_id, unit_group_version,
                unit_internal_id, location, is_reference
         FROM exchanges
         WHERE process_rowid = ?
         ORDER BY is_reference DESC, id ASC`,
      )
      .all(Number(row.row_id)) as Array<Record<string, unknown>>;

    return {
      library: {
        id: String(row.library_id),
        name: String(row.library_name),
        sourceFormat: String(row.source_format),
        license: String(row.license),
        allowExport: Number(row.allow_export) === 1,
        processCount: Number(row.process_count),
        importedAt: String(row.imported_at),
      },
      process: {
        processId: String(row.process_id),
        version: String(row.version),
        name: String(row.name),
        nameZh: String(row.name_zh),
        location: String(row.location),
        referenceYear: row.reference_year === null ? null : Number(row.reference_year),
        referenceFlowId: String(row.reference_flow_id),
        referenceFlowVersion: String(row.reference_flow_version),
        referenceFlowName: String(row.reference_flow_name),
        referenceDirection: String(row.reference_direction),
        referenceAmount: parseFiniteNumber(row.reference_amount),
        referenceUnit: String(row.reference_unit),
        referenceFlowPropertyId: String(row.reference_flow_property_id),
        referenceFlowPropertyVersion: String(row.reference_flow_property_version),
        referenceUnitGroupId: String(row.reference_unit_group_id),
        referenceUnitGroupVersion: String(row.reference_unit_group_version),
        referenceUnitInternalId: String(row.reference_unit_internal_id),
        typeOfDataset: String(row.type_of_dataset),
        classification: String(row.classification),
        generalComment: String(row.general_comment),
      },
      exchanges: exchangeRows.map((exchange) => ({
        internalId: String(exchange.internal_id),
        flowId: String(exchange.flow_id),
        flowVersion: String(exchange.flow_version),
        flowName: String(exchange.flow_name),
        flowType: String(exchange.flow_type).trim() || UNRESOLVED_FLOW_TYPE,
        direction: String(exchange.direction),
        meanAmount: parseFiniteNumber(exchange.mean_amount),
        resultingAmount: parseFiniteNumber(exchange.resulting_amount),
        unitName: String(exchange.unit_name),
        flowPropertyId: String(exchange.flow_property_id),
        flowPropertyVersion: String(exchange.flow_property_version),
        unitGroupId: String(exchange.unit_group_id),
        unitGroupVersion: String(exchange.unit_group_version),
        unitInternalId: String(exchange.unit_internal_id),
        location: String(exchange.location),
        isReference: Number(exchange.is_reference) === 1,
      })),
    };
  } finally {
    db.close();
  }
}

const LCI_AGGREGATE_DATASET_TYPES = new Set(['LCI result', 'LCI']);
const NON_ELEMENTARY_FLOW_TYPES = new Set(['Product flow', 'Waste flow']);

function hasCompleteUnitIdentity(exchange: IndexedExchange): boolean {
  return Boolean(
    exchange.unitName &&
    exchange.flowPropertyId &&
    exchange.flowPropertyVersion &&
    exchange.unitGroupId &&
    exchange.unitGroupVersion,
  );
}

function exchangeUnitObject(exchange: IndexedExchange) {
  return {
    flowPropertyId: exchange.flowPropertyId,
    flowPropertyVersion: exchange.flowPropertyVersion,
    unitGroupId: exchange.unitGroupId,
    unitGroupVersion: exchange.unitGroupVersion,
    internalId: exchange.unitInternalId,
    name: exchange.unitName,
  };
}

export function buildLibraryLciArtifact(
  libraryDirInput: string,
  options: { processId: string; version?: string },
): {
  artifact: JsonRecord;
  summary: {
    processId: string;
    version: string;
    libraryId: string;
    license: string;
    referenceFlowId: string;
    referenceAmount: number;
    referenceUnit: string;
    nonzeroCount: number;
    skippedNonElementaryCount: number;
    unitResolutionComplete: boolean;
  };
} {
  const inspected = inspectLibraryProcess(libraryDirInput, options);
  if (!inspected.library.allowExport) {
    throw new CliError(
      `Library '${inspected.library.name}' (${inspected.library.license}) does not allow LCI export. Re-import with --allow-export if permitted by its license.`,
      {
        code: 'LIBRARY_EXPORT_FORBIDDEN',
        exitCode: 1,
      },
    );
  }

  const processLabel = `${inspected.process.processId}@${inspected.process.version}`;
  const references = inspected.exchanges.filter((exchange) => exchange.isReference);
  const reference = references.length === 1 ? references[0]! : null;
  const refAmount = reference ? (reference.resultingAmount ?? reference.meanAmount) : null;
  if (
    !reference ||
    !reference.flowId ||
    !reference.flowVersion ||
    (reference.direction !== 'Input' && reference.direction !== 'Output') ||
    refAmount === null ||
    refAmount === 0
  ) {
    throw new CliError(
      `Process ${processLabel} lacks a single valid non-zero reference exchange.`,
      {
        code: 'LIBRARY_REFERENCE_EXCHANGE_INVALID',
        exitCode: 1,
      },
    );
  }

  const nonReferenceExchanges = inspected.exchanges.filter((exchange) => !exchange.isReference);
  const isQualifiedAggregate = LCI_AGGREGATE_DATASET_TYPES.has(
    inspected.process.typeOfDataset.trim(),
  );
  if (
    !isQualifiedAggregate &&
    nonReferenceExchanges.some((exchange) => NON_ELEMENTARY_FLOW_TYPES.has(exchange.flowType))
  ) {
    throw new CliError(
      `Process ${processLabel} is not a qualified LCI result (typeOfDataset='${inspected.process.typeOfDataset}') and contains unexpanded technosphere exchanges. Compile and solve the UPR library with model_calculate --library-compile / --library-export-lci first.`,
      {
        code: 'LIBRARY_UPR_REQUIRES_SOLVE',
        exitCode: 1,
      },
    );
  }

  if (!hasCompleteUnitIdentity(reference)) {
    throw new CliError(
      `Process ${processLabel} reference exchange ${reference.internalId} (${reference.flowId}) is missing complete unit identity.`,
      {
        code: 'LIBRARY_LCI_INCOMPLETE_EXCHANGES',
        exitCode: 1,
      },
    );
  }

  let skippedNonElementaryCount = 0;
  const aggregated = new Map<string, { key: JsonRecord; amount: number }>();

  for (const exchange of nonReferenceExchanges) {
    if (NON_ELEMENTARY_FLOW_TYPES.has(exchange.flowType)) {
      skippedNonElementaryCount += 1;
      continue;
    }
    if (exchange.flowType !== 'Elementary flow') {
      throw new CliError(
        `Process ${processLabel} exchange ${exchange.internalId} (${exchange.flowId}) has unresolved or non-elementary flowType '${exchange.flowType}'. Resolve Flow datasets or solve the UPR library with model_calculate --library-compile / --library-export-lci first.`,
        {
          code: 'LIBRARY_LCI_INCOMPLETE_EXCHANGES',
          exitCode: 1,
        },
      );
    }
    const amount = exchange.resultingAmount ?? exchange.meanAmount;
    if (
      amount === null ||
      !exchange.flowId ||
      !exchange.flowVersion ||
      (exchange.direction !== 'Input' && exchange.direction !== 'Output') ||
      !hasCompleteUnitIdentity(exchange)
    ) {
      throw new CliError(
        `Process ${processLabel} elementary exchange ${exchange.internalId} (${exchange.flowId}) is incomplete (missing finite amount, flow identity, valid direction, or unit identity).`,
        {
          code: 'LIBRARY_LCI_INCOMPLETE_EXCHANGES',
          exitCode: 1,
        },
      );
    }
    const key: JsonRecord = {
      flowId: exchange.flowId,
      flowVersion: exchange.flowVersion,
      direction: exchange.direction,
      location: exchange.location || inspected.process.location || null,
      functionType: null,
      unit: exchangeUnitObject(exchange),
    };
    const signature = JSON.stringify(key);
    const existing = aggregated.get(signature);
    if (existing) {
      existing.amount += amount;
    } else {
      aggregated.set(signature, { key, amount });
    }
  }

  const items = [...aggregated.values()].filter((entry) => entry.amount !== 0);
  const resultHeader = {
    uuid: inspected.process.processId,
    version: inspected.process.version,
    relationKind: 'direct',
    quantitativeReference: {
      flowId: reference.flowId,
      flowVersion: reference.flowVersion,
      direction: reference.direction,
      value: refAmount,
      amountField: 'resultingAmount',
      unit: exchangeUnitObject(reference),
    },
  };

  const artifact: JsonRecord = {
    schemaVersion: 1,
    kind: 'lci',
    complete: true,
    source: {
      id: inspected.process.processId,
      version: inspected.process.version,
    },
    result: resultHeader,
    data: {
      result: resultHeader,
      nonzeroCount: items.length,
      items,
    },
  };

  return {
    artifact,
    summary: {
      processId: inspected.process.processId,
      version: inspected.process.version,
      libraryId: inspected.library.id,
      license: inspected.library.license,
      referenceFlowId: reference.flowId,
      referenceAmount: refAmount,
      referenceUnit: reference.unitName,
      nonzeroCount: items.length,
      skippedNonElementaryCount,
      unitResolutionComplete: true,
    },
  };
}
