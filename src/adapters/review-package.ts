import {
  readReviewPackage,
  referenceProgress,
  type ReviewPackage,
} from '../application/review-package.js';
import { invalidResponse } from '../application/review-service-diagnostic.js';
import type { JsonObject } from '../application/dataset-types.js';
import type { FetchLike } from '../lib/transport/http.js';
import { checkService, reviewReader, reviewSession } from './review-read.js';

export function reviewPackage(env: NodeJS.ProcessEnv, fetchImpl: FetchLike): ReviewPackage {
  return async (id) => {
    const session = await reviewSession(env, fetchImpl);
    return readReviewPackage(id, reviewReader(env, fetchImpl, session), async () => {
      const references: JsonObject[] = [];
      let expectedTotal: number | null = null;
      for (;;) {
        const page = await session.client
          .schema('api')
          .rpc(
            'qry_root_review_reference_progress_v2',
            { p_root_review_id: id },
            { count: 'exact' },
          )
          .range(references.length, references.length + 99);
        checkService(page);
        if (expectedTotal !== null && page.count !== expectedTotal) invalidResponse(page.status);
        if (page.count !== null) expectedTotal = page.count;
        const rows = referenceProgress(page.data, page.status);
        references.push(...rows);
        if (page.count === null && rows.length < 100) return references;
        if (
          !Number.isSafeInteger(page.count) ||
          references.length > page.count! ||
          (!rows.length && references.length < page.count!)
        )
          invalidResponse(page.status);
        if (references.length === page.count) return references;
      }
    });
  };
}
