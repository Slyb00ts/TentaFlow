// =============================================================================
// Plik: modules/flows-builder/node-visuals.js
// Opis: Jedno zrodlo ikony, grupy i koloru bloku Flow Buildera - uzywane przez
//       panel blokow, plotno i ustawienia, zeby ten sam blok wygladal wszedzie tak samo.
// =============================================================================

// Backend nazywa ikony po swojemu (zestaw lucide), nasz sprite ma wlasne id.
// Bez tego mapowania kazdy blok spoza listy TYPE_ICON dostawal te sama szara
// ikone zastepcza, wiec paleta wygladala jak 70 kopii jednego wpisu.
const ICON_ALIAS = {
  hourglass: 'clock',
  timer: 'clock',
  grid: 'grid-2x2',
  layout: 'grid-rows',
  table: 'grid-rows',
  merge: 'branch',
  'git-branch': 'branch',
  repeat: 'rotate',
  activity: 'chart-line',
  hash: 'sparkle',
  'scan-text': 'file-text',
  'file-scan': 'image',
  'file-image': 'image',
  'book-open': 'folder',
  'volume-2': 'volume',
  wrench: 'services',
  'help-circle': 'question',
  'align-left': 'list',
  scissors: 'layers',
  eraser: 'transform',
  presentation: 'file',
  'message-circle': 'chat',
  'minimize-2': 'collapse',
};

// node_type -> ikona sprite. Trzymane dla blokow, ktorych ikona z backendu nie
// oddaje roli bloku w flow (np. Code Studio wykonuje komendy w terminalu).
const TYPE_ICON = {
  trigger: 'zap', start: 'zap', bpmn_call_activity: 'workflow',
  llm: 'brain', embeddings: 'sparkle', reranker: 'sparkle',
  stt: 'mic', tts: 'speaker',
  memory: 'database',
  conversation_history: 'chat', session_context: 'database',
  speaker_context: 'user', memory_analyzer: 'sparkle',
  condition: 'branch', switch: 'branch',
  template: 'code', transform: 'transform', router: 'transform',
  data_protection: 'shield', pii_filter: 'filter', tts_clean: 'shield',
  output: 'arrow-right', end: 'arrow-right', activity_result: 'arrow-right',
  persist_turn: 'save',
  spawn: 'users', await_subagents: 'clock', subagent_status: 'chart-line', interval: 'clock',
  workspace_context: 'terminal', patch_review: 'eye',
  exec_command: 'terminal', delegate_cli: 'bot',
  bus_consume: 'bus', bus_publish: 'bus', bus_transform: 'bus',
  external_service: 'globe',
  hl7_message: 'activity',
  fhir_resource: 'file-text',
  file: 'folder',
  send_email: 'mail',
};

const CATEGORY_ICON = {
  trigger: 'zap',
  service: 'chip',
  memory: 'database',
  transform: 'transform',
  logic: 'branch',
  filter: 'shield',
  output: 'arrow-right',
  other: 'puzzle',
  tentaflow: 'chip',
};

// The groups of the block panel. A block without an entry of its own (one an
// addon adds, a new one) goes by the category the server gives it.
const GROUP_BLOCKS = {
  trigger: ['trigger', 'start', 'on_subagent_complete', 'bus_consume'],
  model: ['llm', 'vision_llm', 'stt', 'tts', 'embeddings', 'reranker', 'memory', 'memory_analyzer', 'tts_clean', 'data_protection', 'pii_filter',
    'vision_ocr', 'vision_classify', 'camera_verdict', 'camera_alert'],
  agent: ['agent', 'agent_router', 'agent_context', 'spawn', 'await_subagents', 'subagent_status', 'delegate_cli', 'exec_command',
    'workspace_context', 'patch_review', 'critic_gate', 'task_gate', 'tool_exec', 'ask_user'],
  knowledge: ['knowledge_search', 'store', 'vector', 'chunk', 'embed_chunks', 'document_router', 'document_merge', 'document_parse',
    'page_detect', 'page_detect_pages', 'graphic_elements', 'table_structure', 'ocr', 'ocr_pages', 'vision_parse', 'vision_parse_pages',
    'pdf_rasterize', 'excel_extract', 'pptx_extract', 'word_extract', 'text_extract', 'tentagraf_openie', 'tentagraf_build',
    'rag_query_seed', 'rag_subqueries', 'rag_accumulate', 'rag_followup', 'rag_finalize'],
  transform: ['template', 'transform', 'router', 'sentence_buffer', 'conversation_history', 'session_context', 'speaker_context',
    'compact_context', 'persist_turn', 'interval', 'bus_transform', 'external_service'],
  health: ['hl7_message', 'fhir_resource', 'file'],
  logic: ['condition', 'switch', 'combine', 'map', 'loop', 'subflow', 'platform_switch'],
  output: ['output', 'end', 'activity_result', 'flow_result', 'document_create', 'bus_publish', 'send_email'],
};
const GROUP_OF = new Map(Object.entries(GROUP_BLOCKS).flatMap(([group, types]) => types.map((type) => [type, group])));
const CATEGORY_GROUP = { trigger: 'trigger', service: 'model', memory: 'transform', transform: 'transform', logic: 'logic', filter: 'model', output: 'output' };
export const NODE_GROUPS = [...Object.keys(GROUP_BLOCKS), 'other'];

const GROUP_TONE = { trigger: 'success', model: 'accent', agent: 'info', knowledge: 'accent-2', transform: 'neutral', health: 'info', logic: 'warning', output: 'danger' };
const PROCESS_TONE = {
  bpmn_start: 'success', bpmn_timer_start: 'success', bpmn_message_start: 'success',
  bpmn_end: 'danger', bpmn_error_end: 'danger', bpmn_terminate_end: 'danger',
  bpmn_user_task: 'accent', bpmn_manual_task: 'warning', bpmn_service_task: 'info', bpmn_script_task: 'info',
  bpmn_send_task: 'accent-2', bpmn_receive_task: 'accent-2', bpmn_sub_process: 'neutral', bpmn_call_activity: 'neutral',
  bpmn_boundary_timer: 'warning', bpmn_boundary_message: 'warning', bpmn_boundary_error: 'warning', bpmn_boundary_escalation: 'warning',
  bpmn_timer_catch: 'neutral', bpmn_exclusive_gateway: 'warning', bpmn_parallel_gateway: 'warning', bpmn_inclusive_gateway: 'warning',
  bpmn_event_based_gateway: 'warning',
};

function spriteHas(id) {
  return !!(id && document.getElementById(`i-${id}`));
}

/**
 * Ikona bloku: wlasne mapowanie typu, potem ikona z szablonu (po aliasie na
 * nasz sprite), a na koncu ikona kategorii. Nigdy nie zwraca id spoza sprite'a.
 */
export function nodeIconId(nodeType, templateIcon = '', category = '') {
  const own = TYPE_ICON[nodeType];
  if (spriteHas(own)) return own;
  const raw = String(templateIcon || '');
  const aliased = ICON_ALIAS[raw] || raw;
  if (spriteHas(aliased)) return aliased;
  const cat = CATEGORY_ICON[category];
  return spriteHas(cat) ? cat : 'puzzle';
}

/** The group of the block panel a block belongs to. */
export function nodeGroup(nodeType, category = '') {
  return GROUP_OF.get(nodeType) ?? CATEGORY_GROUP[(category || '').toLowerCase()] ?? 'other';
}

/** CSS colour of a group of blocks. */
export const nodeTone = (group) => `var(--fb-tone-${GROUP_TONE[group] ?? 'neutral'})`;

/** CSS colour of a process element. */
export const processTone = (nodeType) => `var(--fb-tone-${PROCESS_TONE[nodeType] ?? 'accent-2'})`;
