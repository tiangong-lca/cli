import { annualUnit, unitIdentity } from './process-annual-unit.js';
import { datasetRoot } from '../dataset/json.js';
import { sha256Json } from '../platform/canonical-json-hash.js';
import { list, record, resolveProcessReferenceUnit } from './process-reference-unit.js';

type Json = Record<string, unknown>;
export const PROCESS_UNKNOWN_ANNUAL_POLICY = 'process-metadata-unknown-annual.v1' as const;
const SOURCES = 'processDataSet.modellingAndValidation.dataSourcesTreatmentAndRepresentativeness';
const FIELD = `${SOURCES}.annualSupplyOrProductionVolume`;
const METHOD = `${SOURCES}.dataTreatmentAndExtrapolationsPrinciples`;
const NUMBER = '[+-]?(?:\\d+(?:\\.\\d*)?|\\.\\d+)(?:[Ee][+-]?\\d+)?';
export const ANNUAL_PERIOD_PATTERN =
  /(?:\/\s*(?:year|yr|a)\b|\bper\s+(?:year|annum)\b|\/\s*年|每年|年度|年供应|年产)/iu;
const QUANTITY = new RegExp(`^(${NUMBER})\\s+(.+)$`, 'u');
// Deliberately whole-text assertions, not keyword extraction from arbitrary prose.
const BASIS_EN = new RegExp(
  `^For this dataset only, annual quantity is (${NUMBER}) ([^\\s]+)/(?:year|yr), assuming one reference batch per year \\((${NUMBER}) ([^\\s]+) per batch\\); actual annual production is unknown\\.$`,
  'u',
);
const BASIS_ZH = new RegExp(
  `^仅适用于本数据集：年度量为(${NUMBER}) ([^\\s]+)/年，假设每年一个参考批次（每批(${NUMBER}) ([^\\s]+)）；实际年产量未知。$`,
  'u',
);

type Localized = { language: string; text: string };
function localized(value: unknown): Localized[] | null {
  const items = list(value);
  const result: Localized[] = [];
  for (const item of items) {
    const x = record(item);
    if (
      typeof x['@xml:lang'] !== 'string' ||
      !x['@xml:lang'].trim() ||
      typeof x['#text'] !== 'string'
    )
      return null;
    const language = x['@xml:lang'].trim().toLowerCase();
    if (result.some((y) => y.language === language)) return null;
    result.push({ language, text: x['#text'].trim() });
  }
  return result.length ? result : null;
}
/** Exact decimal equivalence without binary floating-point rounding of evidence. */
export function decimalIdentity(text: string): string | null {
  if (
    !new RegExp(`^${NUMBER}$`, 'u').test(text) ||
    !(Number(text) > 0) ||
    !Number.isFinite(Number(text))
  )
    return null;
  const [mantissa, exponent = '0'] = text.replace(/^\+/u, '').toLowerCase().split('e');
  const [integer, fraction = ''] = mantissa!.split('.');
  const digits = (integer + fraction).replace(/^0+/u, '').replace(/0+$/u, '');
  const all = (integer + fraction).replace(/^0+/u, '');
  return `${digits}e${Number(exponent) - fraction.length + all.length - digits.length}`;
}
export function isAnnualSupplyMissingMarker(text: string): boolean {
  return /^9999\s+(?:missing-data-sentinel\/year|缺失数据占位值\/年)$/u.test(text.trim());
}

export function isExplicitUnknownAnnualSupply(value: unknown): boolean {
  return Array.isArray(value) && value.length === 0;
}
export function annualProjectionRequired(payload: Json): boolean {
  const root = datasetRoot(payload, 'process');
  const values = localized(
    record(record(root.modellingAndValidation).dataSourcesTreatmentAndRepresentativeness)
      .annualSupplyOrProductionVolume,
  );
  return !!values?.some((x) => QUANTITY.test(x.text) && !ANNUAL_PERIOD_PATTERN.test(x.text));
}
export function analyzeProcessAnnualVolume(
  payload: Json,
  documents: readonly Json[] = [],
  options: { allowUnknownAnnual?: boolean } = {},
) {
  const root = datasetRoot(payload, 'process');
  const sources = record(
    record(root.modellingAndValidation).dataSourcesTreatmentAndRepresentativeness,
  );
  const candidate_sha256 = sha256Json(payload);
  if (
    options.allowUnknownAnnual === true &&
    isExplicitUnknownAnnualSupply(sources.annualSupplyOrProductionVolume)
  ) {
    return {
      status: 'accepted_unknown' as const,
      policy: PROCESS_UNKNOWN_ANNUAL_POLICY,
      representation: 'unknown_annual_opt_in' as const,
      ruleVerification: false as const,
      candidate_sha256,
      issues: [] as Array<{ code: string; message: string; path: string }>,
    };
  }
  const values = localized(sources.annualSupplyOrProductionVolume);
  const result = (
    status: 'passed' | 'failed' | 'unresolved' | 'not_applicable',
    code?: string,
    message?: string,
    path = FIELD,
  ) => ({
    status,
    candidate_sha256,
    issues: code ? [{ code, message: message!, path }] : [],
  });
  if (values?.some(({ text }) => isAnnualSupplyMissingMarker(text))) {
    return result(
      'failed',
      'annual_supply_or_production_volume_missing',
      'An explicit missing-data marker cannot establish an annual quantity.',
    );
  }
  const unsupported = () =>
    result(
      'failed',
      'annual_volume_format_unsupported',
      'Use a complete annual quantity and unit. A parenthetical unit label must match the stated unit.',
    );
  if (!values) return result('not_applicable');
  if (values.some((x) => !QUANTITY.test(x.text))) {
    return values.some((x) => ANNUAL_PERIOD_PATTERN.test(x.text))
      ? unsupported()
      : result('not_applicable');
  }
  const numbers = values.map((x) => decimalIdentity(QUANTITY.exec(x.text)![1]!));
  if (numbers.some((x) => x === null || x !== numbers[0]))
    return result(
      'failed',
      'annual_volume_quantity_conflict',
      'Annual quantities must be finite, positive and equivalent across languages.',
    );
  const units = new Map<string, string>();
  for (const value of values) {
    if (!ANNUAL_PERIOD_PATTERN.test(value.text)) continue;
    const reading = annualUnit(QUANTITY.exec(value.text)![2]!);
    if (reading.status === 'unsupported') return unsupported();
    if (reading.status === 'conflict')
      return result(
        'failed',
        'annual_volume_unit_conflict',
        'The parenthetical label conflicts with the annual unit.',
      );
    units.set(value.language, reading.unit);
  }
  if (new Set(units.values()).size > 1)
    return result(
      'failed',
      'annual_volume_unit_conflict',
      'Annual units must agree across languages.',
    );
  if (units.size === values.length)
    return { ...result('passed'), representation: 'explicit_annual' as const };
  const datasetType = record(
    record(root.modellingAndValidation).LCIMethodAndAllocation,
  ).typeOfDataSet;
  if (datasetType !== 'Unit process, single operation' && datasetType !== 'Unit process, black box')
    return result(
      'failed',
      'annual_volume_basis_unsupported',
      'One-reference-batch fallback applies only to an explicitly declared unit process.',
      METHOD,
    );
  const basis = localized(sources.dataTreatmentAndExtrapolationsPrinciples);
  if (
    !basis ||
    basis.length !== values.length ||
    basis.some((x) => !values.some((y) => x.language === y.language))
  )
    return result(
      'failed',
      'annual_volume_basis_missing',
      'Platform projection requires matching localized annual derivation in dataTreatmentAndExtrapolationsPrinciples.',
      METHOD,
    );
  const parsed = basis.map((x) =>
    (x.language === 'en' ? BASIS_EN : x.language === 'zh' ? BASIS_ZH : null)?.exec(x.text),
  );
  if (parsed.some((x) => !x))
    return result(
      'failed',
      'annual_volume_basis_unsupported',
      'Use the documented one-reference-batch-per-year declaration; arbitrary prose, negations and unsupported fallback assumptions cannot establish annual evidence.',
      METHOD,
    );
  const unit = resolveProcessReferenceUnit(payload, documents);
  if (unit.status !== 'passed')
    return {
      ...result(unit.status, 'annual_volume_reference_unresolved', unit.message),
      dependencies: unit.dependencies,
    };
  const mean = decimalIdentity(String(unit.exchange.meanAmount));
  const resulting = unit.exchange.resultingAmount;
  if (!mean || (resulting !== undefined && decimalIdentity(String(resulting)) !== mean))
    return result(
      'failed',
      'annual_volume_reference_amount_conflict',
      'Reference batch amount must be positive and unambiguous.',
    );
  const reference = list(unit.exchange.referenceToFlowDataSet).map(record)[0]!;
  const descriptions = localized(
    unit.exchange.functionalUnitOrOther ?? reference['common:shortDescription'],
  );
  for (const [index, item] of basis.entries()) {
    const match = parsed[index]!;
    if (
      decimalIdentity(match[1]!) !== numbers[0] ||
      decimalIdentity(match[3]!) !== mean ||
      numbers[0] !== mean ||
      unitIdentity(match[2]!) !== unitIdentity(unit.unit) ||
      unitIdentity(match[4]!) !== unitIdentity(unit.unit)
    )
      return result(
        'failed',
        'annual_volume_basis_conflict',
        'Annual value, reference batch, units and one-batch derivation must agree in every language.',
        METHOD,
      );
    const text = values.find((x) => x.language === item.language)!.text;
    const explicitUnit = units.get(item.language);
    if (explicitUnit !== undefined) {
      if (explicitUnit !== unitIdentity(unit.unit))
        return result(
          'failed',
          'annual_volume_unit_conflict',
          'Annual unit differs from the exact reference unit.',
        );
    } else {
      const suffix = QUANTITY.exec(text)![2]!;
      const description = descriptions?.find((x) => x.language === item.language)?.text;
      if (!description || (suffix !== description && suffix !== `${unit.unit} ${description}`))
        return result(
          'failed',
          'annual_volume_projection_mismatch',
          'Display suffix must match this reference exchange’s localized functional unit or Flow description.',
        );
    }
  }
  return {
    ...result('passed'),
    representation: 'platform_projection' as const,
    unit: unit.unit,
    amount: QUANTITY.exec(values[0]!.text)![1],
    period: 'year',
    basis: 'one_reference_batch_per_year',
    dependencies: unit.dependencies,
    methodology: basis.map((x) => ({
      language: x.language,
      path: METHOD,
      text_sha256: sha256Json(x.text),
    })),
  };
}
