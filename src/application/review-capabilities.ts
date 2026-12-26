import { isObject } from './dataset-types.js';
import { invalidResponse } from './review-service-diagnostic.js';

export type ReviewCapabilities = () => Promise<{
  actor: string;
  environment: string;
  roles: string[];
  capabilities: Record<string, boolean>;
}>;

export function capabilityFacts(data: unknown, status: number) {
  if (
    !isObject(data) ||
    !Array.isArray(data.roles) ||
    !data.roles.every((role) => typeof role === 'string') ||
    !isObject(data.capabilities) ||
    !Object.values(data.capabilities).every((flag) => typeof flag === 'boolean')
  )
    invalidResponse(status);
  return { roles: data.roles, capabilities: data.capabilities as Record<string, boolean> };
}
