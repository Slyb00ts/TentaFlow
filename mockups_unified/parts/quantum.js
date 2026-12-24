const h = Math.SQRT1_2;
const bell = { amplitudes: [h, 0, 0, 0, 0, 0, h, 0], numQubits: 2 };
const gate = (name, ...qubits) => ({ kind: { Gate: { gate: name, qubits } }, conditions: [] });
const words = { circuit: 'Obwód', palette: 'Bramki', empty: 'Puste miejsce', add_gate: 'Dodaj bramkę', remove: 'Usuń', apply: 'Zastosuj', control: 'sterujący', target: 'cel', measure: 'pomiar', reset: 'zerowanie', barrier: 'bariera', global_phase: 'faza', classical: 'wynik', qubit: 'kubit', clbit: 'bit', operand: 'argument', column: 'kolumna', conditional: 'warunkowa', readout: 'odczyt', mixed: 'mieszany', group_single: 'Jeden kubit', group_rotation: 'Obroty', group_two: 'Dwa kubity', group_meta: 'Pomiar', bad_angle: 'Wpisz liczbę albo wyrażenie z pi' };
const set = (box, tag, props) => Object.assign(box.querySelector(tag), props);

export default {
  id: 'kwanty', title: 'TentaQuant',
  boxes: [
    { title: 'Obwód', width: 12, tags: 'tf-quantum-circuit', html: `<tf-quantum-circuit id="qc" min-columns="16"></tf-quantum-circuit>`,
      mount: (b) => set(b, '#qc', { labels: words, circuit: { numQubits: 3, numClbits: 2, qubitRegisters: [{ name: 'q', size: 3 }], clbitRegisters: [{ name: 'c', size: 2 }], ops: [gate('H', 0), gate('Cx', 0, 1), gate({ Rz: Math.PI / 4 }, 2), gate('Cz', 1, 2), gate('X', 0), { kind: { Measure: { qubit: 0, clbit: 0 } }, conditions: [] }, { kind: { Measure: { qubit: 1, clbit: 1 } }, conditions: [] }] } }) },
    { title: 'Kula Blocha', width: 3, tags: 'tf-bloch-sphere', html: `<div class="mu-center"><tf-bloch-sphere size="170" label="kubit 0"></tf-bloch-sphere></div>`, mount: (b) => set(b, 'tf-bloch-sphere', { vector: [0.7, 0.2, 0.68] }) },
    { title: 'Stan wielu kubitów', width: 3, tags: 'tf-qsphere', html: `<div class="mu-center"><tf-qsphere size="170"></tf-qsphere></div>`, mount: (b) => set(b, 'tf-qsphere', { labels: { qsphere: 'Stan', empty: 'brak stanu', north: 'same zera', south: 'same jedynki', probability: 'szansa', phase: 'faza', more: 'i jeszcze {n}' }, state: bell }) },
    { title: 'Macierz gęstości', width: 3, tags: 'tf-density-plot', html: `<div class="mu-center"><tf-density-plot size="170"></tf-density-plot></div>`,
      mount: (b) => set(b, 'tf-density-plot', { labels: { density: 'Macierz gęstości', empty: 'brak macierzy', real: 'Re', imaginary: 'Im' }, matrix: { dim: 4, labels: ['00', '01', '10', '11'], rho: Array.from({ length: 16 }, (_, i) => ([0, 3, 12, 15].includes(i) ? 0.5 : 0)).flatMap((re) => [re, 0]) } }) },
    { title: 'Splątanie', width: 3, tags: 'tf-entanglement-graph', html: `<tf-entanglement-graph width="248" height="34"></tf-entanglement-graph>`, mount: (b) => set(b, 'tf-entanglement-graph', { labels: { entanglement: 'Splątanie', empty: 'nic nie jest splątane', mutual: 'wspólna informacja', concurrence: 'splątanie', bits: 'bit' }, numQubits: 4, pairs: [{ qubits: [0, 1], mutualInformation: 2, concurrence: 1 }, { qubits: [1, 3], mutualInformation: 0.7, concurrence: 0.4 }] }) },
    { title: 'Szansa każdego wyniku', width: 6, tags: 'tf-state-bars', html: `<tf-state-bars height="170"></tf-state-bars>`, mount: (b) => set(b, 'tf-state-bars', { labels: { amplitudes: 'Amplitudy', phase: 'faza', empty: 'brak stanu', more: 'i jeszcze {n}' }, state: { amplitudes: [0.62, 0, 0.2, 0.1, 0.34, 0, 0.1, 0.62, 0.05, 0.1, 0.1, 0, 0.1, 0.05, 0.12, 0], numQubits: 3 } }) },
    { title: 'Pomiary', width: 6, tags: 'tf-shot-histogram', html: `<tf-shot-histogram height="170"></tf-shot-histogram>`, mount: (b) => set(b, 'tf-shot-histogram', { labels: { histogram: 'Pomiary', empty: 'brak pomiarów', shots: 'pomiary', probability: 'szansa', interval: 'przedział 95%', more: 'i jeszcze {n}' }, series: [{ id: 'm', label: 'Pomiar', counts: { '00': 517, '01': 21, '10': 18, '11': 468 }, shots: 1024 }] }) },
  ],
};
