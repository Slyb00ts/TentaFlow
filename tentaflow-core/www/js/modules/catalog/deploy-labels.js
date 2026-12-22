// ===== File: modules/catalog/deploy-labels.js - Names of engines, deploy methods and deploy stages, shared by the progress window and the Services screen =====

import { I18n } from '/js/i18n.js';
import * as ManifestStore from '/js/modules/catalog/manifest-store.js';

// What Core reports as the stage of a deployment. One node reports codes; a
// cluster deploy (`cdeploy_phase`) reports sentences written for its log.
const STAGES = {
  'pull-base': 'pull_base',
  'build-image': 'build_image',
  'image-built': 'image_built',
  'fetch-assets': 'fetch_assets',
  'download-model': 'download_model',
  'downloading-vision': 'download_model',
  'load-model': 'load_model',
  starting: 'starting',
  'health-check': 'health_check',
  ready: 'ready',
  'Deploy klastra uruchomiony': 'cluster_begin',
  'P0: pobieranie modelu': 'download_model',
  'P1: start head (Ray GCS)': 'cluster_head',
  'P2: build kontenera head': 'cluster_head_build',
  'P3: Ray GCS head': 'cluster_head_wait',
  'P4: start workerów (join Ray)': 'cluster_workers',
  'P4: klaster Ray gotowy': 'cluster_joined',
  'P5: start vllm serve': 'starting',
  'P6: ładowanie modelu (serve ready)': 'load_model',
};

/// The stage in the reader's words. A stage this page does not know is only said
/// to be in progress; its code stays in the technical details and in the log.
export function stageName(stage) {
  if (!stage) return '';
  return I18n.t(`deploy.stage.${Object.hasOwn(STAGES, stage) ? STAGES[stage] : 'other'}`);
}

/// The engine's name from the catalog. A slim node or an older one may know
/// fewer engines than the node the service runs on.
export function engineName(engineId) {
  return ManifestStore.byId(engineId)?.engine?.name || I18n.t('deploy.engine_unknown');
}

/// A service goes by the name it was given; Core stores the engine id there when
/// the manifest had no name.
export function serviceName(service) {
  const given = service.displayName;
  return given && given !== service.engineId ? given : engineName(service.engineId);
}

/// The wizard says `native`, a stored service says which kind of native runtime.
export function methodName(method) {
  const kind = String(method || '').split('_')[0];
  if (kind === 'cluster') return I18n.t('deploy.method_cluster');
  return ['docker', 'native', 'external'].includes(kind) ? I18n.t(`catalog.method_${kind}`) : '';
}
