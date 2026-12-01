/** Deterministic triage over exact, locally resolved inventory evidence. */
export type InventoryTriageState =
  'pass' | 'deterministic_fix_hint' | 'review_required' | 'advisory_log';
type Direction = 'Input' | 'Output';
type FlowType = 'Product' | 'Waste' | 'Elementary';
type Amount = number | string;
type Reference = Readonly<Record<string, string>>;
type Subject = { kind: 'process' | 'flow'; id: string; version: string };

export type InventoryFlowEvidence = {
  subject: Subject;
  type: FlowType;
  unit: string;
  property?: { name: string; pointer: string; value: Reference };
  compartment?: 'upper_air' | 'standard_air' | 'emission' | 'land_transformation';
  particle?: 'PM2.5' | 'PM10';
  land?: 'From' | 'To';
  liquid?: 'freshwater' | 'seawater' | 'effluent';
  characterizedDirection?: Direction;
};
export type InventoryExchangeEvidence = {
  id: string;
  pointer: string;
  flow: InventoryFlowEvidence;
  flowReference: Reference;
  direction: Direction;
  comment?: string;
  meanAmount?: Amount;
  resultingAmount?: Amount;
};
export type InventoryTriageInput = {
  subject: Subject;
  referenceId: string;
  exchanges: readonly InventoryExchangeEvidence[];
  authoredBasis?: string;
  activity?: 'ground' | 'aviation';
  boundary?: 'biological' | 'concentration' | 'high_energy_refining' | 'desalination';
  numberOfItems?: Reference;
  standardAir?: readonly { flow: InventoryFlowEvidence; reference: Reference }[];
  /** Additional locally resolved exact-flow uses, including other inventories. */
  otherFlowUses?: readonly InventoryExchangeEvidence[];
};

type EditValue = Amount | Reference;
type Operation = { op: 'test' | 'replace'; path: string; value: EditValue };
type StateWithFinding = Exclude<InventoryTriageState, 'pass'>;
type Finding = {
  rule: string;
  state: StateWithFinding;
  subject: Subject;
  evidence: { exchange_ids: readonly string[]; detail: string };
  operations: readonly Operation[];
};
export type InventoryTriageReport = {
  contract: 'inventory_triage.v1';
  subject: Subject;
  state: InventoryTriageState;
  findings: readonly Finding[];
};

const amountFields = ['meanAmount', 'resultingAmount'] as const;
const referenceField = 'referenceToFlowDataSet';
const exchangeId = '@dataSetInternalID';
const flowKey = (flow: InventoryFlowEvidence) =>
  JSON.stringify([flow.subject.id, flow.subject.version]);
const volumeOrMass =
  /\[tg_io_uom_tag\s*=\s*(?:m[³3]|kg)\s*\]|\b\d+(?:\.\d+)?\s*(?:m[³3]|kg)(?![\w/])/iu;
const impactProperty = /ctue|comparative toxic|ecotoxicity|toxicity equivalen/iu;
const tkm =
  /(?:\b1\s*(?:t|tonne)\s*[*·⋅×-]?\s*km\b|\bper\s+(?:t|tonne)\s*[*·⋅×-]?\s*km\b|每?\s*1\s*吨[·* ]*(?:公里|千米))/iu;
const reagent = /reagent|solvent|consumed as|丙酮|乙醇|氯苯|氯化氢|氟化物|过氧化氢|投入/iu;
const uncertainRelease = /collected dust|unknown medium|medium unknown|收集粉尘|介质未知/iu;
const clearGroundRelease = /emission|released|stack|排放|释放/iu;

function amount(row: InventoryExchangeEvidence): number {
  const raw = row.resultingAmount ?? row.meanAmount;
  if (raw === undefined || (typeof raw === 'string' && raw.trim() === '')) return Number.NaN;
  return Number(raw);
}

function exchangePreimages(row: InventoryExchangeEvidence): Operation[] {
  const operations: Operation[] = [
    { op: 'test', path: `${row.pointer}/${exchangeId}`, value: row.id },
    { op: 'test', path: `${row.pointer}/${referenceField}`, value: row.flowReference },
    { op: 'test', path: `${row.pointer}/exchangeDirection`, value: row.direction },
  ];
  for (const field of amountFields) {
    const old = row[field];
    if (old !== undefined)
      operations.push({ op: 'test', path: `${row.pointer}/${field}`, value: old });
  }
  return operations;
}

function amountEdits(row: InventoryExchangeEvidence, next: number): Operation[] {
  const operations = exchangePreimages(row);
  for (const field of amountFields) {
    const old = row[field];
    if (old !== undefined) {
      operations.push({
        op: 'replace',
        path: `${row.pointer}/${field}`,
        value: typeof old === 'string' ? String(next) : next,
      });
    }
  }
  return operations;
}

function exchangeEdit(
  row: InventoryExchangeEvidence,
  field: string,
  after: EditValue,
): Operation[] {
  return [
    ...exchangePreimages(row),
    { op: 'replace', path: `${row.pointer}/${field}`, value: after },
  ];
}

function consistentAmount(row: InventoryExchangeEvidence): boolean {
  const value = amount(row);
  return (
    Number.isFinite(value) &&
    value > 0 &&
    amountFields.every((field) => row[field] === undefined || Number(row[field]) === value)
  );
}

function matchMass(a: number, b: number): boolean {
  return Number.isFinite(a) && Number.isFinite(b) && Math.abs(a - b) <= 1e-10 * Math.max(a, b);
}

export function analyzeInventoryTriage(input: InventoryTriageInput): InventoryTriageReport {
  const { subject, exchanges } = input;
  const findings: Finding[] = [];
  const add = (
    rule: string,
    state: StateWithFinding,
    rows: readonly InventoryExchangeEvidence[],
    detail: string,
    operations: readonly Operation[] = [],
    target = subject,
  ) =>
    findings.push({
      rule,
      state,
      subject: target,
      evidence: { exchange_ids: rows.map((row) => row.id), detail },
      operations,
    });

  const references = exchanges.filter((row) => row.id === input.referenceId);
  const reference = references[0];
  if (references.length !== 1) {
    add(
      'reference_unresolved',
      'advisory_log',
      references,
      'A unique quantitative reference is required.',
    );
  } else {
    const { flow, direction } = reference!;
    if (flow.type === 'Elementary') {
      add(
        'elementary_reference_policy',
        'review_required',
        [reference!],
        'An elementary quantitative reference requires a modeling policy.',
      );
    } else if (
      (flow.type === 'Product' && direction === 'Input') ||
      (flow.type === 'Waste' && direction === 'Output')
    ) {
      add(
        'reference_direction_conflict',
        'review_required',
        [reference!],
        'The reference sign conflicts with the ordinary supply or treatment contract.',
      );
    } else if (
      flow.unit === 'kg*km' &&
      amount(reference!) === 1 &&
      tkm.test([input.authoredBasis, reference!.comment].join(' '))
    ) {
      if (consistentAmount(reference!)) {
        add(
          'freight_reference_scale',
          'deterministic_fix_hint',
          [reference!],
          'One tonne-kilometre equals 1,000 kg·km.',
          amountEdits(reference!, 1_000),
        );
      } else {
        add(
          'freight_reference_scale',
          'review_required',
          [reference!],
          'The authored basis conflicts with the reference amount fields.',
        );
      }
    }
  }

  const uses = [...exchanges, ...(input.otherFlowUses ?? [])];
  const seen = new Set<string>();
  for (const row of exchanges) {
    const flow = row.flow;
    const key = flowKey(flow);
    const property = flow.property;
    if (
      flow.type !== 'Elementary' &&
      property &&
      impactProperty.test(property.name) &&
      !seen.has(key)
    ) {
      seen.add(key);
      const conflict = uses.some(
        (use) => flowKey(use.flow) === key && volumeOrMass.test(use.comment ?? ''),
      );
      const replacement = input.numberOfItems;
      if (flow.unit === 'Item(s)' && replacement && !conflict) {
        add(
          'technosphere_impact_property',
          'deterministic_fix_hint',
          [row],
          'Use the exact Number of items property reference.',
          [
            { op: 'test', path: property.pointer, value: property.value },
            { op: 'replace', path: property.pointer, value: replacement },
          ],
          flow.subject,
        );
      } else {
        add(
          'technosphere_impact_property',
          'review_required',
          [row],
          'Confirm the reference quantity and compatible physical property.',
          [],
          flow.subject,
        );
      }
    }
    if (row === reference || flow.type !== 'Elementary') continue;
    if (
      row.direction === 'Input' &&
      ['emission', 'upper_air', 'standard_air'].includes(flow.compartment ?? '') &&
      reagent.test(row.comment ?? '')
    ) {
      add(
        'reagent_on_emission_interface',
        'review_required',
        [row],
        'The comment describes reagent consumption on an emission interface.',
      );
      continue;
    }
    if (
      row.direction === 'Output' &&
      flow.compartment === 'upper_air' &&
      flow.particle &&
      input.activity !== 'aviation'
    ) {
      const compatible = (input.standardAir ?? []).filter(
        (candidate) =>
          candidate.flow.type === 'Elementary' &&
          candidate.flow.compartment === 'standard_air' &&
          candidate.flow.particle === flow.particle &&
          candidate.flow.unit === 'kg' &&
          flow.unit === 'kg',
      );
      const candidate = compatible[0];
      const duplicate =
        candidate &&
        exchanges.some(
          (other) =>
            flowKey(other.flow) === flowKey(candidate.flow) && other.direction === 'Output',
        );
      const comment = row.comment ?? '';
      if (
        compatible.length === 1 &&
        candidate &&
        !duplicate &&
        input.activity === 'ground' &&
        clearGroundRelease.test(comment) &&
        !uncertainRelease.test(comment)
      ) {
        add(
          'ground_particulate_compartment',
          'deterministic_fix_hint',
          [row],
          'Use the unique compatible standard-air release flow.',
          exchangeEdit(row, referenceField, candidate.reference),
        );
      } else {
        add(
          'ground_particulate_compartment',
          'review_required',
          [row],
          'Confirm release medium, particle size, and a unique unused standard-air reference.',
        );
      }
    }
    if (
      flow.compartment === 'land_transformation' &&
      flow.land === 'To' &&
      flow.unit === 'm2' &&
      flow.characterizedDirection === 'Output' &&
      row.direction === 'Input' &&
      consistentAmount(row)
    ) {
      const sameFlow = exchanges.filter((other) => flowKey(other.flow) === key);
      const from = exchanges.filter(
        (other) =>
          other.flow.compartment === 'land_transformation' &&
          other.flow.land === 'From' &&
          other.flow.unit === 'm2' &&
          other.direction === 'Input' &&
          consistentAmount(other) &&
          amount(other) === amount(row),
      );
      if (sameFlow.length === 1 && from.length === 1) {
        add(
          'land_destination_direction',
          'deterministic_fix_hint',
          [row, ...from],
          'A unique equal-area From input determines the direction of To.',
          [...exchangePreimages(from[0]!), ...exchangeEdit(row, 'exchangeDirection', 'Output')],
        );
      }
    }
  }

  if (
    references.length === 1 &&
    reference!.direction === 'Output' &&
    reference!.flow.type === 'Product' &&
    reference!.flow.unit === 'kg' &&
    consistentAmount(reference!)
  ) {
    const inlets = exchanges.filter(
      (row) =>
        row.direction === 'Input' && row.flow.unit === 'm3' && row.flow.liquid === 'freshwater',
    );
    const otherOutputs = exchanges.filter(
      (row) => row !== reference && row.direction === 'Output' && amount(row) !== 0,
    );
    const isolated =
      inlets.length === 1 &&
      otherOutputs.length === 1 &&
      !exchanges.some(
        (row) =>
          row !== inlets[0] && row.direction === 'Input' && row.flow.liquid && amount(row) > 0,
      ) &&
      otherOutputs[0]!.flow.type === 'Waste' &&
      otherOutputs[0]!.flow.unit === 'kg' &&
      otherOutputs[0]!.flow.liquid === 'effluent' &&
      consistentAmount(inlets[0]!) &&
      consistentAmount(otherOutputs[0]!);
    if (isolated) {
      const feed = inlets[0]!;
      const out = amount(reference!) + amount(otherOutputs[0]!);
      if (matchMass(amount(feed), out) && !matchMass(amount(feed) * 1_000, out)) {
        add(
          'water_intake_scale',
          'deterministic_fix_hint',
          [feed, reference!, ...otherOutputs],
          'The recorded number closes in kg; scale the freshwater intake to m³ at 1,000 kg/m³.',
          [
            ...exchangePreimages(reference!),
            ...exchangePreimages(otherOutputs[0]!),
            ...amountEdits(feed, amount(feed) / 1_000),
          ],
        );
      }
    } else if (
      !input.boundary &&
      !exchanges.some((row) => row.direction === 'Input' && row.flow.liquid === 'seawater') &&
      inlets.reduce((sum, row) => sum + amount(row), 0) > amount(reference!) &&
      !otherOutputs.some((row) => row.flow.liquid === 'effluent')
    ) {
      add(
        'water_intake_unclosed',
        'review_required',
        inlets,
        'Intake exceeds 1 m³/kg without a corroborating liquid outlet.',
      );
    }
  }
  const states = findings.map((finding) => finding.state);
  const precedence: readonly InventoryTriageState[] = [
    'review_required',
    'deterministic_fix_hint',
    'advisory_log',
  ];
  return {
    contract: 'inventory_triage.v1',
    subject,
    state: precedence.find((candidate) => states.some((state) => state === candidate)) ?? 'pass',
    findings,
  };
}
