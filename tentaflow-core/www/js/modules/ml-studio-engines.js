// ===== File: ml-studio-engines.js - the training engines of ML Studio and what each of them starts from =====

import { I18n } from '/js/i18n.js';

const t = (key) => I18n.t(`ml_studio.train.${key}`);

// Presety modeli bazowych zgodne z manifestem ml-training. „source" rozróżnia
// model dostępny w serwisie od pobieranego z HuggingFace (chip pochodzenia w f00).
export const FT_BASE_MODELS = [
  {
    // Qwen2.5 (arch qwen2) działa z pinowanym transformers==4.46.3 i jest bez bramki.
    // Qwen3.5 (qwen3_5) wymagałby nowszego transformers (łańcuch trl/peft) - świadomie
    // rekomendujemy model, który trenuje się out-of-box na obecnym backendzie.
    id: 'Qwen/Qwen2.5-0.5B-Instruct',
    name: 'Qwen2.5-0.5B',
    subKey: 'ft.model_qwen05_sub',
    params: '0.5 B',
    context: '32k',
    license: 'Apache-2.0',
    source: 'hf',
    recommended: true,
  },
  {
    id: 'meta-llama/Llama-3.2-1B',
    name: 'Llama-3.2-1B',
    subKey: 'ft.model_llama1_sub',
    params: '1 B',
    context: '128k',
    license: 'Llama 3.2 Comm.',
    source: 'hf',
  },
  {
    id: 'Qwen/Qwen2.5-7B',
    name: 'Qwen2.5-7B',
    subKey: 'ft.model_qwen7_sub',
    params: '7 B',
    context: '128k',
    license: 'Apache-2.0',
    source: 'hf',
  },
];

export const RECOG_VARIANTS = [
  { id: 'nano', name: 'Nano', descKey: 'recog.variant_nano' },
  { id: 'small', name: 'Small', descKey: 'recog.variant_balanced' },
  { id: 'medium', name: 'Medium', descKey: 'recog.variant_medium' },
  { id: 'base', name: 'Base', descKey: 'recog.variant_base' },
  { id: 'large', name: 'Large', descKey: 'recog.variant_large' },
];

// Warianty backbone'u klasyfikatora atrybutu (timm). Kolejność = od najlżejszego
// do najlepszej jakości; opisy trzymają się konwencji kart RF-DETR.
export const CLF_VARIANTS = [
  { id: 'mobilenetv4', name: 'MobileNetV4', descKey: 'recog.clf_mobilenet' },
  { id: 'efficientnet_b0', name: 'EfficientNet-B0', descKey: 'recog.variant_balanced' },
  { id: 'resnet50', name: 'ResNet-50', descKey: 'recog.clf_resnet' },
];

/// The engine a deployed training service runs, by the key its tasks are recorded under.
export const TRAINERS = {
  'ml-training': 'llm', 'rfdetr-training': 'recognition', 'classifier-training': 'classifier', 'ocr-training': 'ocr', 'autogluon-training': 'autogluon',
};

/// `[id, name]` of what an engine can train, the id being the model its version is approved under and
/// its calls are recorded with. AutoGluon chooses its models itself, so a call to it is recorded as `AutoGluon`.
export function trainerModels(engine) {
  const TASKS = ['classification', 'regression'];
  const tasks = (what) => TASKS.map((id) => [id, `${what}, ${t('task_' + id)}`]);
  switch (engine) {
    case 'llm': return FT_BASE_MODELS.map(({ id, name }) => [id, name]);
    case 'recognition': return RECOG_VARIANTS.map(({ id, name }) => [id, `RF-DETR ${name}`]);
    case 'classifier': return CLF_VARIANTS.map(({ id, name }) => [id, name]);
    case 'ocr': return [['ocr', t('reader')]];
    case 'autogluon': return tasks('AutoGluon');
    case 'speech': return ['tiny', 'base', 'small', 'large-v3-turbo'].map((size) => [`openai/whisper-${size}`, `Whisper ${size}`]);
    case 'rust': return [
      ['tentaflow/LogisticRegression', t('model_logistic')], ['tentaflow/LinearRegression', t('model_linear')],
      ['tentaflow/MajorityClass', t('model_majority')], ['tentaflow/Mean', t('model_mean')],
      ...[['DecisionTree', 'model_tree'], ['RandomForest', 'model_forest']].flatMap(([id, key]) => (
        ['Classifier', 'Regressor'].map((kind, i) => [`smartcore/${id}${kind}`, `${t(key)}, ${t('task_' + TASKS[i])}`]))),
      // Older trainings are recorded as a whole.
      ...tasks(t('tabular')),
    ];
    default: return [];
  }
}
