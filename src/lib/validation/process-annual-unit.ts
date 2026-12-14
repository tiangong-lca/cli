// Only exact equal-scale identities. Case, prefixes and compound dimensions matter.
// In particular, "ton" can denote different masses and must not imply a tonne.
const UNIT_ALIASES = new Map<string, string>([
  ['tonne', 't'],
  ['tonnes', 't'],
  ['metric tonne', 't'],
  ['metric tonnes', 't'],
  ['吨', 't'],
  ['公吨', 't'],
  ['kilogram', 'kg'],
  ['kilograms', 'kg'],
  ['千克', 'kg'],
  ['公斤', 'kg'],
  ['立方米', 'm3'],
  ['m³', 'm3'],
  ['千瓦时', 'kWh'],
  ['兆瓦时', 'MWh'],
  ['吉瓦时', 'GWh'],
  ['太瓦时', 'TWh'],
  // Keep the multiplier in the identity. It is never equivalent to plain vkm.
  ['百万车辆公里', 'Mio.vkm'],
]);

// An annotation must itself name a recognized unit. In particular a single
// Chinese word can be a note about the estimate, not a second unit.
const ANNOTATION_UNITS = new Set([
  ...UNIT_ALIASES.values(),
  'g',
  'm',
  'm2',
  'km',
  'MJ',
  'GJ',
  'vkm',
]);

export function unitIdentity(unit: string): string {
  return UNIT_ALIASES.get(unit) ?? unit;
}

const PERIOD = /(?:\/\s*(?:year|yr|a|年)|\s+per\s+(?:year|annum))$/iu;
const PARENTHESES = /^([^()（）]+?)(?:\(([^()（）]+)\)|（([^()（）]+)）)?$/u;

function unitToken(text: string): string | null {
  const token = text.trim();
  if (token === 'missing-data-sentinel' || token === '缺失数据占位值') return null;
  if (UNIT_ALIASES.has(token)) return unitIdentity(token);
  // Other single tokens are compared literally. Do not infer aliases from free text.
  return /^[\p{L}µμ°%][\p{L}\p{N}µμ°%·*.^_-]*$/u.test(token) ? token : null;
}

type UnitReading =
  { status: 'explicit'; unit: string } | { status: 'conflict' } | { status: 'unsupported' };

/** Parse one complete annual suffix. A translated label must agree with the primary unit. */
export function annualUnit(suffix: string): UnitReading {
  const parts = PARENTHESES.exec(suffix);
  if (!parts) return { status: 'unsupported' };
  const primary = parts[1]!.trim();
  if (!PERIOD.test(primary)) return { status: 'unsupported' };
  const unit = unitToken(primary.replace(PERIOD, ''));
  if (!unit) return { status: 'unsupported' };
  const label = parts[2] ?? parts[3];
  if (label !== undefined) {
    const annotation = unitToken(label.trim().replace(PERIOD, ''));
    if (!annotation || !ANNOTATION_UNITS.has(annotation)) return { status: 'unsupported' };
    if (annotation !== unit) return { status: 'conflict' };
  }
  return { status: 'explicit', unit };
}
