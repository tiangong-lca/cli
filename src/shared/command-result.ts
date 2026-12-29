import { commandErrorCategories, type CommandErrorCategory } from './command-error-categories.js';
export type NextAction = { description: string; command?: string };

export type CommandResult = {
  schemaVersion: 1;
  operation: string;
  status: 'completed' | 'accepted' | 'partial' | 'failed' | 'unknown';
  outcome: string;
  summary: string;
  data: Record<string, unknown>;
  context: Record<string, unknown>;
  completeness: Record<string, unknown>;
  artifacts: Array<{ path: string; purpose: string; bytes: number }>;
  warnings: Array<{ code: string; message: string }>;
  error: null | {
    category: CommandErrorCategory;
    code: string;
    message: string;
    httpStatus?: number;
    serviceCode?: string;
    timedOut?: boolean;
  };
  nextActions: NextAction[];
  replyTemplate: string | null;
};

export type CommandIO = { exitCode: number; stdout: string; stderr: string };

export class CommandInputError extends Error {
  constructor(
    readonly code: string,
    message: string,
    readonly category: CommandErrorCategory = commandErrorCategories.get(code) ?? 'input',
  ) {
    super(message);
  }
}

export function result(operation: string): CommandResult {
  return {
    schemaVersion: 1,
    operation,
    status: 'completed',
    outcome: 'completed',
    summary: '',
    data: {},
    context: {},
    completeness: {},
    artifacts: [],
    warnings: [],
    error: null,
    nextActions: [],
    replyTemplate: null,
  };
}
