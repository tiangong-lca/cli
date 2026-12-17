import { CommandInputError } from '../shared/command-result.js';
import { isObject, object, text, type JsonObject } from './dataset-types.js';

export type SourceDownload = { id: string; version: string; output: string };
export type SourceAttachment = {
  path: string;
  source_uri: string;
  bytes: number;
  sha256: string;
  content_type: string;
};
export type DownloadSourceAttachments = (
  input: SourceDownload,
) => Promise<{ environment: string; files: SourceAttachment[] }>;

export function sourceDownloadRequest(input: JsonObject): SourceDownload {
  const id = text(input.id, '--id').toLowerCase();
  const version = text(input.version, '--version');
  if (
    !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u.test(id) ||
    !/^\d{2}\.\d{2}\.\d{3}$/u.test(version)
  )
    throw new CommandInputError(
      'IDENTITY_INVALID',
      'Provide a Source UUID and an exact version in 00.00.000 format.',
      'input',
    );
  return { id, version, output: text(input.output, '--output') };
}

const prefix = '../external_docs/';
export function sourceAttachmentKeys(content: JsonObject) {
  const source = object(content.sourceDataSet, 'sourceDataSet');
  const info = object(source.sourceInformation, 'sourceInformation');
  const raw = object(info.dataSetInformation, 'dataSetInformation').referenceToDigitalFile;
  const entries = Array.isArray(raw) ? raw : [raw];
  if (raw == null || entries.length === 0)
    throw new CommandInputError(
      'SOURCE_ATTACHMENTS_MISSING',
      'This Source has no digital file references.',
      'precondition',
    );
  const keys = new Map<string, string>();
  for (const entry of entries) {
    const uri = isObject(entry) ? entry['@uri'] : entry;
    if (
      typeof uri !== 'string' ||
      !uri.startsWith(prefix) ||
      /[\p{Cc}\p{Cs}\\%?#:]/u.test(uri) ||
      uri
        .slice(prefix.length)
        .split('/')
        .some((part) => !part || part === '.' || part === '..' || part.trim() !== part)
    )
      throw new CommandInputError(
        'SOURCE_ATTACHMENT_URI_INVALID',
        'Every file must use a safe ../external_docs/ object path.',
        'precondition',
      );
    keys.set(uri, uri.slice(prefix.length).split('/').map(encodeURIComponent).join('/'));
  }
  return keys;
}
