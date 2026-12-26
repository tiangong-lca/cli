import { reviewWindow, workloadItem, type ReviewWorkload } from '../application/review-workload.js';
import type { FetchLike } from '../lib/transport/http.js';
import { checkService, reviewSession } from './review-read.js';

export function reviewWorkload(env: NodeJS.ProcessEnv, fetchImpl: FetchLike): ReviewWorkload {
  return async ({ limit, offset, role }) => {
    const { client, actor, environment } = await reviewSession(env, fetchImpl);
    const response = await client.schema('api').rpc('qry_review_get_member_workload_summary_v1', {
      p_page: Math.floor(offset / limit) + 1,
      p_page_size: limit,
      p_role: role ?? null,
    });
    checkService(response);
    const page = reviewWindow(response.data, response.status, offset, limit);
    return {
      records: page.records.map((row) => workloadItem(row, response.status)),
      total: page.total,
      actor,
      environment,
    };
  };
}
