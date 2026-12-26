import { capabilityFacts, type ReviewCapabilities } from '../application/review-capabilities.js';
import type { FetchLike } from '../lib/transport/http.js';
import { checkService, reviewSession } from './review-read.js';

export function reviewCapabilities(
  env: NodeJS.ProcessEnv,
  fetchImpl: FetchLike,
): ReviewCapabilities {
  return async () => {
    const { client, actor, environment } = await reviewSession(env, fetchImpl);
    const response = await client.schema('api').rpc('qry_review_get_capabilities_v1', {});
    checkService(response);
    return { ...capabilityFacts(response.data, response.status), actor, environment };
  };
}
