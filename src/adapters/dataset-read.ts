// data-api-relations: contacts, flowproperties, flows, lifecyclemodels, processes, sources, unitgroups
// data-api-dynamic-relation-expression: datasetTables[type]
import {
  datasetTables,
  datasetWrappers,
  isObject,
  type DatasetType,
  type DatasetQuery,
  type DatasetPage,
  type DatasetRead,
  type DatasetSummaryRecord,
  type JsonObject,
} from '../application/dataset-types.js';
import {
  createSupabaseDataClient,
  requireSupabaseRestRuntime,
} from '../lib/transport/supabase-client.js';
import { createSupabaseDataRuntime } from '../lib/auth/supabase-session.js';
import { assertOnlineFetch, type FetchLike } from '../lib/transport/http.js';
import { normalizeSupabaseProcessPayload } from '../lib/transport/supabase-rest.js';
import { CliError } from '../shared/errors.js';

const SAFE_SERVICE_CODE = /^(?:[0-9A-Z]{2}[0-9]{3}|PGRST[0-9]{3})$/u;
const TIMEOUT_PATTERN = /(?:TimeoutError|AbortError|timed out|statement timeout)/iu;

export class DatasetReadError extends CliError {
  readonly httpStatus?: number;
  readonly serviceCode?: string;
  readonly timedOut: boolean;

  constructor(options: { httpStatus?: number; serviceCode?: string; timedOut: boolean }) {
    super(options.timedOut ? 'Dataset read timed out.' : 'Dataset read failed.', {
      code: 'DATASET_READ_FAILED',
      exitCode: 1,
    });
    this.name = 'DatasetReadError';
    if (options.httpStatus !== undefined) this.httpStatus = options.httpStatus;
    if (options.serviceCode !== undefined) this.serviceCode = options.serviceCode;
    this.timedOut = options.timedOut;
  }
}

function buildDatasetReadError(
  status: number,
  error: { code?: unknown; message?: unknown; details?: unknown },
): DatasetReadError {
  const httpStatus = status > 0 ? status : undefined;
  const rawCode = typeof error.code === 'string' ? error.code.trim() : '';
  const serviceCode = SAFE_SERVICE_CODE.test(rawCode) ? rawCode : undefined;
  const diagnosticParts = [error.message, error.details].filter(
    (part): part is string => typeof part === 'string' && part.length > 0,
  );
  const timedOut =
    serviceCode === '57014' ||
    httpStatus === 408 ||
    httpStatus === 504 ||
    (httpStatus === undefined && TIMEOUT_PATTERN.test(diagnosticParts.join(' ')));
  return new DatasetReadError({
    ...(httpStatus !== undefined ? { httpStatus } : {}),
    ...(serviceCode !== undefined ? { serviceCode } : {}),
    timedOut,
  });
}

function datasetTransportFetch(
  fetchImpl: FetchLike,
  onObservedTotal: (total: number | null) => void,
): FetchLike {
  return async (url, init) => {
    const response = await fetchImpl(url, init);
    if (response.status === 404) {
      onObservedTotal(null);
      // PostgREST JS treats HTTP 404 with an array body as a successful empty query.
      // Missing routes/proxies must fail closed rather than claiming no dataset exists.
      const body = await response.text();
      const objectBody = body.trimStart().startsWith('{');
      return new Response(objectBody ? body : '{}', {
        status: 404,
        headers: { 'content-type': 'application/json' },
      });
    }
    const rangeHeader = response.headers.get('content-range');
    const match = rangeHeader ? /\/(\d+)$/u.exec(rangeHeader.trim()) : null;
    onObservedTotal(match ? Number(match[1]) : null);
    return response;
  };
}

function exactLinkValue(value: unknown): value is string | null {
  return value === null || (typeof value === 'string' && value.length > 0);
}

type DatasetPageConnection = ReturnType<typeof createSupabaseDataClient> & {
  takeAuthError?: () => unknown;
  takeObservedTotal?: () => number | null;
};

export function datasetReader(env: NodeJS.ProcessEnv, fetchImpl: FetchLike): DatasetRead {
  return datasetPageReader(() => {
    assertOnlineFetch(fetchImpl);
    const runtime = createSupabaseDataRuntime({
      runtime: requireSupabaseRestRuntime(env),
      fetchImpl,
      timeoutMs: 10_000,
    });
    let authError: unknown = null;
    let observedTotal: number | null = null;
    const dataClient = createSupabaseDataClient(
      runtime,
      datasetTransportFetch(fetchImpl, (total) => {
        observedTotal = total;
      }),
      10_000,
      {
        onAuthError: (error) => {
          authError = error;
        },
        abortOnTimeout: true,
      },
    );
    return {
      ...dataClient,
      takeAuthError: () => {
        const captured = authError;
        authError = null;
        return captured;
      },
      takeObservedTotal: () => {
        const captured = observedTotal;
        observedTotal = null;
        return captured;
      },
    };
  });
}

export function datasetPageReader(connect: () => DatasetPageConnection): DatasetRead {
  const read = async (
    type: DatasetType,
    input: DatasetQuery,
  ): Promise<DatasetPage<DatasetSummaryRecord>> => {
    const {
      client,
      restBaseUrl,
      takeAuthError = () => null,
      takeObservedTotal = () => null,
    } = connect();
    const includeContent = input.includeContent !== false;
    const omitExactCount = input.omitExactCount === true;
    const columns = [
      'id',
      'version',
      'user_id',
      'state_code',
      'modified_at',
      ...(includeContent ? ['json'] : []),
      ...(includeContent && type === 'model' ? ['json_tg'] : []),
      ...(type === 'process' ? ['model_id', 'model_version'] : []),
    ].join(',');
    const applyFilters = (selectedColumns: string, withExactCount: boolean) => {
      let query = withExactCount
        ? client.from(datasetTables[type]).select(selectedColumns, { count: 'exact' })
        : client.from(datasetTables[type]).select(selectedColumns);
      if (input.id) query = query.eq('id', input.id);
      if (input.version && input.version !== 'latest') query = query.eq('version', input.version);
      if (input.owner) query = query.eq('user_id', input.owner);
      if (input.state !== undefined) query = query.eq('state_code', input.state);
      return input.version === 'latest'
        ? query.order('version', { ascending: false })
        : query.order('id').order('version');
    };
    const response = await applyFilters(columns, !omitExactCount).range(
      input.offset,
      input.offset + input.limit - (omitExactCount ? 0 : 1),
    );
    const authError = takeAuthError();
    if (authError) throw authError;
    if (response.error) throw buildDatasetReadError(response.status, response.error);
    const observedTotal = takeObservedTotal();
    const total = response.count ?? (omitExactCount ? observedTotal : null);
    const maxRows = omitExactCount ? input.limit + 1 : input.limit;
    if (
      !Array.isArray(response.data) ||
      response.data.length > maxRows ||
      (total !== null && (!Number.isSafeInteger(total) || total < 0))
    )
      throw new CliError('Dataset response was not an array.', {
        code: 'DATASET_RESPONSE_INVALID',
        exitCode: 1,
      });
    let hasMore: boolean | undefined;
    if (omitExactCount) {
      if (response.data.length > input.limit) {
        hasMore = true;
      } else if (response.data.length === 0) {
        hasMore = false;
      } else if (total !== null) {
        hasMore = input.offset + response.data.length < total;
      } else {
        // Guard against server-side row caps returning <= limit rows while later records exist.
        const probeOffset = input.offset + response.data.length;
        const probe = await applyFilters('id', false).range(probeOffset, probeOffset);
        const probeAuthError = takeAuthError();
        if (probeAuthError) throw probeAuthError;
        if (probe.error) throw buildDatasetReadError(probe.status, probe.error);
        if (!Array.isArray(probe.data) || probe.data.length > 1)
          throw new CliError('Dataset response was not an array.', {
            code: 'DATASET_RESPONSE_INVALID',
            exitCode: 1,
          });
        hasMore = probe.data.length > 0;
      }
    }
    const rows =
      omitExactCount && response.data.length > input.limit
        ? response.data.slice(0, input.limit)
        : response.data;
    const records: DatasetSummaryRecord[] = rows.map((row: unknown) => {
      if (
        !isObject(row) ||
        typeof row.id !== 'string' ||
        !row.id ||
        typeof row.version !== 'string' ||
        !row.version ||
        (input.id !== undefined && row.id !== input.id) ||
        (input.version !== undefined && input.version !== 'latest' && row.version !== input.version)
      )
        throw new CliError('Dataset response has invalid identity.', {
          code: 'DATASET_RESPONSE_INVALID',
          exitCode: 1,
        });
      let content: JsonObject | undefined;
      if (includeContent) {
        content = normalizeSupabaseProcessPayload(row.json, `${row.id}@${row.version}`);
        if (!isObject(content[datasetWrappers[type]]))
          throw new CliError('Dataset response has an unexpected content type.', {
            code: 'DATASET_RESPONSE_INVALID',
            exitCode: 1,
          });
      }
      return {
        type,
        id: row.id,
        version: row.version,
        modifiedAt: typeof row.modified_at === 'string' ? row.modified_at : null,
        stateCode: typeof row.state_code === 'number' ? row.state_code : null,
        owner: typeof row.user_id === 'string' ? row.user_id : null,
        ...(content !== undefined ? { content } : {}),
        ...(includeContent && type === 'model' && isObject(row.json_tg)
          ? { modelGraph: row.json_tg }
          : {}),
        ...(type === 'process' && exactLinkValue(row.model_id) ? { model_id: row.model_id } : {}),
        ...(type === 'process' && exactLinkValue(row.model_version)
          ? { model_version: row.model_version }
          : {}),
      };
    });
    return {
      records,
      total,
      ...(hasMore !== undefined ? { hasMore } : {}),
      environment: new URL(restBaseUrl).origin,
    };
  };
  return read as DatasetRead;
}
