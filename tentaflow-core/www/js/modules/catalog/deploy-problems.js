// ===== File: modules/catalog/deploy-problems.js - why a deployment failed, in the reader's words =====

import { I18n } from '/js/i18n.js';

// The causes Core reads from the log of an engine (`services/deploy/engine_stop.rs`).
const STOPPED = /engine stopped while starting \((\w+)\)(?:: ([^]*))?$/;
const CAUSES = [
  'gpu_shared', 'gpu_memory', 'model_access', 'model_missing', 'model_unsupported', 'disk', 'port',
  'no_gpu', 'network', 'killed',
];

/** The error of a deployment as a sentence. One this page does not know is shown as Core gave it. */
export function deployProblem(message) {
  const [, cause, said] = STOPPED.exec(message ?? '') ?? [];
  if (!cause) return message;
  if (CAUSES.includes(cause)) return I18n.t(`deploy.stopped.${cause}`);
  return said ? I18n.t('deploy.stopped.said', { said }) : I18n.t('deploy.stopped.silent');
}
