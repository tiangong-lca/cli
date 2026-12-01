import assert from 'node:assert/strict';
import test from 'node:test';
import { runDatasetValidate } from '../src/lib/dataset/validate.js';
import {
  analyzeInventoryTriage,
  type InventoryExchangeEvidence,
  type InventoryFlowEvidence,
  type InventoryTriageInput,
} from '../src/lib/validation/inventory-triage.js';

const process = { kind: 'process', id: 'proc-inventory', version: '01.00.000' } as const;
const flow = (
  id: string,
  overrides: Partial<InventoryFlowEvidence> = {},
): InventoryFlowEvidence => ({
  type: 'Product',
  unit: 'kg',
  subject: { kind: 'flow', id, version: 'v1' },
  ...overrides,
});
const row = (
  id: string,
  evidence: InventoryFlowEvidence,
  overrides: Partial<InventoryExchangeEvidence> = {},
): InventoryExchangeEvidence => ({
  id,
  pointer: `/processDataSet/exchanges/exchange/${id}`,
  flow: evidence,
  flowReference: { '@refObjectId': evidence.subject.id, '@version': evidence.subject.version },
  direction: 'Output',
  resultingAmount: '1',
  ...overrides,
});
const product = flow('flow-product');
const demand = row('0', product);
const analyze = (
  exchanges: readonly InventoryExchangeEvidence[],
  options: Partial<InventoryTriageInput> = {},
) => analyzeInventoryTriage({ subject: process, referenceId: '0', exchanges, ...options });

test('quantitative reference states preserve separate policy and sign evidence', () => {
  assert.equal(analyze([demand]).state, 'pass');
  assert.equal(analyze([]).state, 'advisory_log');
  assert.equal(analyze([demand, demand]).findings[0]?.rule, 'reference_unresolved');
  const signed = [
    row('0', product, { direction: 'Input' }),
    row('0', flow('flow-waste', { type: 'Waste' })),
  ];
  for (const ref of signed) {
    const result = analyze([ref]);
    assert.equal(result.state, 'review_required');
    assert.equal(result.findings[0]?.rule, 'reference_direction_conflict');
    assert.deepEqual(result.findings[0]?.operations, []);
  }
  assert.equal(
    analyze([row('0', flow('flow-emergy', { type: 'Elementary' }))]).findings[0]?.rule,
    'elementary_reference_policy',
  );
  assert.equal(
    analyze([row('0', flow('flow-waste', { type: 'Waste' }), { direction: 'Input' })]).state,
    'pass',
  );
});

test('freight basis emits safe preimages for both supplied amount fields', () => {
  const freight = row('0', flow('flow-freight', { unit: 'kg*km' }), { meanAmount: 1 });
  const snapshot = structuredClone(freight);
  const report = analyze([freight], { authoredBasis: '1 t·km' });
  assert.equal(report.contract, 'inventory_triage.v1');
  assert.equal(report.state, 'deterministic_fix_hint');
  assert.deepEqual(freight, snapshot);
  const edits = report.findings[0]!.operations;
  assert.deepEqual(edits.slice(3), [
    { op: 'test', path: `${freight.pointer}/meanAmount`, value: 1 },
    { op: 'test', path: `${freight.pointer}/resultingAmount`, value: '1' },
    { op: 'replace', path: `${freight.pointer}/meanAmount`, value: 1_000 },
    { op: 'replace', path: `${freight.pointer}/resultingAmount`, value: '1000' },
  ]);
  assert.equal(
    analyze([{ ...freight, meanAmount: '10' }], { authoredBasis: 'per t*km' }).state,
    'review_required',
  );
  assert.equal(
    analyze([{ ...freight, resultingAmount: '2' }], { authoredBasis: '每1吨公里' }).state,
    'pass',
  );
  assert.equal(
    analyze([{ ...freight, resultingAmount: undefined, comment: '每1吨公里' }]).state,
    'deterministic_fix_hint',
  );
  assert.equal(
    analyze([{ ...freight, meanAmount: undefined, comment: 'per t*km' }]).state,
    'deterministic_fix_hint',
  );
  assert.equal(analyze([freight], { authoredBasis: 'vehicle-kilometre' }).state, 'pass');
  const missing = [undefined, '', '-1', 'invalid'] as const;
  for (const value of missing) {
    assert.equal(analyze([{ ...demand, resultingAmount: value }]).state, 'pass');
  }
});

test('impact property checks aggregate exact-flow evidence with conservative conflict handling', () => {
  const pointer = '/flowDataSet/flowProperties/flowProperty/0/referenceToFlowPropertyDataSet';
  const equipment = flow('flow-equipment', {
    unit: 'Item(s)',
    property: {
      name: 'CTUe',
      pointer,
      value: { '@refObjectId': 'property-toxicity', '@version': 'v1' },
    },
  });
  const replacement = { '@refObjectId': 'property-count', '@version': 'v1' };
  const options = { numberOfItems: replacement };
  const use = row('1', equipment, { direction: 'Input' });
  const report = analyze([demand, use, row('2', equipment)], options);
  assert.equal(report.findings.length, 1);
  assert.deepEqual(report.findings[0]?.subject, equipment.subject);
  assert.deepEqual(report.findings[0]?.operations, [
    { op: 'test', path: pointer, value: equipment.property?.value },
    { op: 'replace', path: pointer, value: replacement },
  ]);
  assert.equal(analyze([demand, use]).state, 'review_required');
  const ambiguous = { ...use, comment: 'Measured as [tg_io_uom_tag=m3]' };
  assert.equal(
    analyze([demand, use], { ...options, otherFlowUses: [ambiguous] }).state,
    'review_required',
  );
  assert.equal(analyze([demand, { ...use, comment: '0.3 kg' }], options).state, 'review_required');
  assert.equal(
    analyze([demand, row('1', { ...equipment, type: 'Waste', unit: 'kg' })], options).state,
    'review_required',
  );
  assert.equal(
    analyze([demand, row('1', { ...equipment, type: 'Elementary' })], options).state,
    'pass',
  );
  assert.equal(
    analyze(
      [demand, row('1', { ...equipment, property: { ...equipment.property!, name: 'Mass' } })],
      options,
    ).state,
    'pass',
  );
  const older = row(
    '1',
    { ...equipment, subject: { ...equipment.subject, version: 'v0' } },
    { comment: '0.3 kg' },
  );
  assert.equal(
    analyze([demand, use], { ...options, otherFlowUses: [older] }).state,
    'deterministic_fix_hint',
  );
});

test('particulate and reagent rules check exact targets, boundary and paired interfaces', () => {
  const upper = flow('flow-pm-upper', {
    type: 'Elementary',
    compartment: 'upper_air',
    particle: 'PM2.5',
  });
  const ground = flow('flow-pm-ground', {
    ...upper,
    subject: { ...upper.subject, id: 'flow-pm-ground' },
    compartment: 'standard_air',
  });
  const target = {
    flow: ground,
    reference: { '@refObjectId': 'flow-pm-ground', '@version': 'v1' },
  };
  const pm = row('1', upper, { comment: 'Ground stack emission' });
  const options = { activity: 'ground', standardAir: [target] } as const;
  const fix = analyze([demand, pm], options);
  assert.equal(fix.state, 'deterministic_fix_hint');
  assert.deepEqual(fix.findings[0]?.operations.at(-1), {
    op: 'replace',
    path: `${pm.pointer}/referenceToFlowDataSet`,
    value: target.reference,
  });
  assert.equal(analyze([demand, pm], { ...options, activity: 'aviation' }).state, 'pass');
  assert.equal(analyze([demand, pm], { standardAir: [target] }).state, 'review_required');
  assert.equal(analyze([demand, pm], { activity: 'ground' }).state, 'review_required');
  assert.equal(
    analyze([demand, pm], { ...options, standardAir: [target, target] }).state,
    'review_required',
  );
  assert.equal(analyze([demand, pm, row('2', ground)], options).state, 'review_required');
  assert.equal(
    analyze([demand, pm, row('2', ground, { direction: 'Input' })], options).state,
    'deterministic_fix_hint',
  );
  for (const comment of [undefined, 'captured for treatment', 'emission or collected dust']) {
    assert.equal(analyze([demand, { ...pm, comment }], options).state, 'review_required');
  }
  assert.equal(
    analyze([demand, row('1', { ...upper, particle: undefined })], options).state,
    'pass',
  );
  assert.equal(
    analyze([demand, row('1', { ...upper, unit: 'g' })], options).state,
    'review_required',
  );
  for (const override of [
    { type: 'Product' },
    { compartment: 'emission' },
    { particle: 'PM10' },
    { unit: 'g' },
  ] as const) {
    assert.equal(
      analyze([demand, pm], {
        ...options,
        standardAir: [{ ...target, flow: { ...ground, ...override } }],
      }).state,
      'review_required',
    );
  }
  const solvent = row(
    '2',
    flow('flow-acetone-air', { type: 'Elementary', compartment: 'emission' }),
    { direction: 'Input', comment: 'Consumed as solvent' },
  );
  const conflict = analyze([demand, pm, solvent], options);
  assert.equal(conflict.state, 'review_required');
  assert.equal(conflict.findings[1]?.rule, 'reagent_on_emission_interface');
  assert.deepEqual(conflict.findings[1]?.operations, []);
  assert.equal(
    analyze([demand, { ...solvent, flow: { ...solvent.flow, compartment: undefined } }]).state,
    'pass',
  );
});

test('land destination only changes direction with a unique compatible equal-area pair', () => {
  const land = { type: 'Elementary', unit: 'm2', compartment: 'land_transformation' } as const;
  const from = row('1', flow('flow-land-from', { ...land, land: 'From' }), {
    direction: 'Input',
    resultingAmount: '5',
  });
  const to = row(
    '2',
    flow('flow-land-to', { ...land, land: 'To', characterizedDirection: 'Output' }),
    { direction: 'Input', resultingAmount: '5' },
  );
  const report = analyze([demand, from, to]);
  assert.deepEqual(report.findings[0]?.operations.at(-1), {
    op: 'replace',
    path: `${to.pointer}/exchangeDirection`,
    value: 'Output',
  });
  assert.ok(
    report.findings[0]?.operations.some(
      (op) => op.path === `${from.pointer}/resultingAmount` && op.op === 'test',
    ),
  );
  for (const rows of [
    [to],
    [from, to, { ...to, id: '3', direction: 'Output' as const }],
    [from, { ...from, id: '3' }, to],
    [{ ...from, resultingAmount: '4' }, to],
    [{ ...from, resultingAmount: 'x' }, to],
    [{ ...from, direction: 'Output' as const }, to],
    [{ ...from, flow: { ...from.flow, unit: 'ha' } }, to],
    [from, { ...to, flow: { ...to.flow, characterizedDirection: 'Input' as const } }],
    [from, { ...to, flow: { ...to.flow, unit: 'ha' } }],
    [from, { ...to, direction: 'Output' as const }],
    [from, { ...to, resultingAmount: '0' }],
  ])
    assert.equal(analyze([demand, ...rows]).state, 'pass');
});

test('water closure requires unique physical evidence and exempts legitimate boundaries', () => {
  const productWater = { ...demand, resultingAmount: '1000' };
  const freshwater = row(
    '1',
    flow('flow-water', { type: 'Elementary', unit: 'm3', liquid: 'freshwater' }),
    { direction: 'Input', meanAmount: 1310, resultingAmount: '1310' },
  );
  const outlet = row('2', flow('flow-effluent', { type: 'Waste', liquid: 'effluent' }), {
    resultingAmount: '310',
  });
  const result = analyze([productWater, freshwater, outlet]);
  assert.equal(result.state, 'deterministic_fix_hint');
  assert.deepEqual(result.findings[0]?.operations.slice(-2), [
    { op: 'replace', path: `${freshwater.pointer}/meanAmount`, value: 1.31 },
    { op: 'replace', path: `${freshwater.pointer}/resultingAmount`, value: '1.31' },
  ]);
  assert.equal(
    analyze([productWater, { ...freshwater, meanAmount: 1.31, resultingAmount: '1.31' }, outlet])
      .state,
    'pass',
  );
  assert.equal(analyze([productWater, freshwater]).state, 'review_required');
  assert.equal(
    analyze([productWater, freshwater, { ...outlet, flow: { ...outlet.flow, unit: 'm3' } }]).state,
    'pass',
  );
  assert.equal(
    analyze([productWater, freshwater, { ...outlet, flow: { ...outlet.flow, type: 'Product' } }])
      .state,
    'pass',
  );
  assert.equal(
    analyze([productWater, freshwater, { ...outlet, flow: { ...outlet.flow, liquid: undefined } }])
      .state,
    'review_required',
  );
  assert.equal(
    analyze([productWater, freshwater, { ...outlet, resultingAmount: 'bad' }]).state,
    'pass',
  );
  assert.equal(analyze([productWater, { ...freshwater, meanAmount: 12 }, outlet]).state, 'pass');
  assert.equal(
    analyze([productWater, freshwater, row('4', product, { resultingAmount: 0 }), outlet]).state,
    'deterministic_fix_hint',
  );
  assert.equal(analyze([productWater, freshwater, row('4', product), outlet]).state, 'pass');
  assert.equal(
    analyze([productWater, { ...freshwater, flow: { ...freshwater.flow, unit: 'kg' } }]).state,
    'pass',
  );
  assert.equal(
    analyze([productWater, { ...freshwater, flow: { ...freshwater.flow, liquid: 'seawater' } }])
      .state,
    'pass',
  );
  const seawater = row(
    '3',
    flow('flow-seawater', { type: 'Elementary', unit: 'm3', liquid: 'seawater' }),
    { direction: 'Input' },
  );
  assert.equal(analyze([productWater, freshwater, seawater]).state, 'pass');
  assert.equal(analyze([productWater, freshwater, seawater, outlet]).state, 'pass');
  for (const boundary of [
    'biological',
    'concentration',
    'high_energy_refining',
    'desalination',
  ] as const) {
    assert.equal(analyze([productWater, freshwater], { boundary }).state, 'pass');
  }
  assert.equal(
    analyze([{ ...productWater, flow: { ...product, unit: 'Item(s)' } }, freshwater]).state,
    'pass',
  );
  const extreme = Number.MAX_VALUE;
  assert.equal(
    analyze([
      { ...productWater, resultingAmount: extreme },
      { ...freshwater, meanAmount: extreme, resultingAmount: extreme },
      { ...outlet, resultingAmount: extreme },
    ]).state,
    'pass',
  );
});

test('local row validation only attaches explicitly supplied evidence for the exact Process revision', async () => {
  const raw = {
    processDataSet: {
      processInformation: { dataSetInformation: { 'common:UUID': process.id } },
      administrativeInformation: {
        publicationAndOwnership: { 'common:dataSetVersion': process.version },
      },
    },
  };
  const other = { contactDataSet: {} };
  const options = { inputPath: 'synthetic', rawInput: [raw, other] };
  const original = await runDatasetValidate(options);
  const index = original.rows[0]!.index;
  const base = { subject: process, exchanges: [demand], referenceId: '0' };
  const withEvidence = async (subject: InventoryTriageInput['subject']) =>
    runDatasetValidate({ ...options, inventoryTriage: new Map([[index, { ...base, subject }]]) });
  const attached = await withEvidence(process);
  assert.equal(attached.rows[0]?.inventory_triage?.state, 'pass');
  assert.equal(attached.rows[0]?.status, original.rows[0]?.status);
  for (const subject of [
    { ...process, kind: 'flow' },
    { ...process, id: 'proc-other' },
    { ...process, version: '01.00.001' },
  ] satisfies InventoryTriageInput['subject'][]) {
    assert.equal((await withEvidence(subject)).rows[0]?.inventory_triage, undefined);
  }
  const wrongRow = await runDatasetValidate({
    ...options,
    inventoryTriage: new Map([[original.rows[1]!.index, base]]),
  });
  assert.equal(wrongRow.rows[1]?.inventory_triage, undefined);
  assert.equal(attached.files.report, null);
});
