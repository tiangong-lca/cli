import { CliError, toErrorPayload } from './errors.js';
import type { CommandIO as CliResult, NextAction } from './command-result.js';
/** Project a failure consistently at the process IO boundary. */
export function cliFailure(
  error: unknown,
  options?: { emitJsonStdout?: boolean; nextActions?: NextAction[] },
): CliResult {
  const base = toErrorPayload(error);
  const payload =
    options?.nextActions && options.nextActions.length > 0
      ? { ...base, nextActions: options.nextActions }
      : base;
  const serialized = `${JSON.stringify(payload)}\n`;
  return {
    exitCode: error instanceof CliError ? error.exitCode : 1,
    stdout: options?.emitJsonStdout ? serialized : '',
    stderr: serialized,
  };
}
