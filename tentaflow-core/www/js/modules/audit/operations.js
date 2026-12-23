// =============================================================================
// File: modules/audit/operations.js
// Purpose: The name of a refused operation as a place in the console and what
//          was tried there. The log keeps the name of the protocol; there are
//          over a thousand of them, so they are told apart by how they begin
//          and end. One this file does not know is shown by its own name.
// Example: operationName('ServiceListRequest') -> 'Serwisy: podgląd'
// =============================================================================

import { I18n } from '/js/i18n.js';

/** How a name begins -> the words the console uses for that place. The first match wins. */
const PLACES = [
  [/^Iam\w*Organization/, 'nav.organizations'],
  [/^(Iam|Sso)/, 'nav.users'],
  [/^(Settings|Network|Tls|Environment|Storage)/, 'nav.settings'],
  [/^(Service|Container|Deploy|SuggestService)/, 'nav.services'],
  [/^(Catalog|Hub|Nim|Ngc|Engine)/, 'nav.catalog'],
  [/^Cluster/, 'nav.clusters'],
  [/^(Mesh|Sync|Baseline)/, 'nav.mesh'],
  [/^(Model|Alias)/, 'nav.models'],
  [/^Flow/, 'nav.flows_user'],
  [/^Prompt/, 'nav.prompts'],
  [/^(Agent|Tools)/, 'nav.agents'],
  [/^Skills/, 'nav.skills'],
  [/^Scheduler/, 'nav.scheduler'],
  [/^Rules/, 'nav.rules'],
  [/^Robot/, 'nav.robots'],
  [/^Map/, 'nav.maps'],
  [/^Documents/, 'nav.documents'],
  [/^ApiKey/, 'nav.access_keys'],
  [/^Registry/, 'nav.registries'],
  [/^RoleCatalog/, 'nav.roles_catalog'],
  [/^(Legal|Compliance)/, 'nav.legal'],
  [/^Profiling/, 'nav.profiling_sessions'],
  [/^OrgStructure/, 'nav.org_structure'],
  [/^Token/, 'nav.analytics'],
  [/^Dashboard/, 'nav.dashboard'],
  [/^Audit/, 'nav.audit'],
  [/^Events/, 'nav.events'],
  [/^Chat/, 'nav.chat'],
  [/^Translate/, 'nav.translate'],
  [/^(Addon|Apps)/, 'nav.addons'],
  [/^(ProviderAccount|MyOAuth)/, 'nav.my_accounts'],
  [/^Meeting/, 'apps.meeting.name'],
  [/^ProjectStudio/, 'apps.projekty.name'],
  [/^CodeStudio/, 'apps.code-studio.name'],
  [/^MlStudio/, 'apps.ml-studio.name'],
  [/^Benchmark/, 'apps.benchmark-studio.name'],
  [/^TentaNas/, 'apps.tentanas.name'],
  [/^TentaQuant/, 'apps.tentaquant.name'],
  [/^Bus/, 'apps.tentabus.name'],
  [/^S3/, 's3.title'],
  [/^Sla/, 'sla.title'],
];

const VIEWS = /(List\w*|Get|Detail|Status|Overview|Catalog|Info|Browse|Search|Preview|Members|OnNode|Stats|Report|Read|Log|Logs|Sessions|Summary|Metrics\w*|Manifest|Presets|Usage|Versions|History|Progress|Rights|Identity|Topology|Capabilities|Download|Export|Tree|Grep|Diff)$/;
const CHANGES = /(Set\w*|Save|Create|Delete|Update|Upsert|Start|Stop|Cancel|Add|Remove|Revoke|Clear|Install|Uninstall|Grant|Commit|Run|Apply|Import|Migrate|Reset|Rotate|Pause|Resume|Decide|Approve|Reject|Deploy|Redeploy|Write|Rename|Destroy|Mount|Wipe|Assign|Unassign|Publish|Restore|Retry|Discard|Archive|Cleanup|Connect|Control|Toggle|Pin|Confirm|Finalize|Push|Sync|Merge|Command)$/;

export function operationName(request) {
  const operation = String(request).replace(/Request$/, '');
  const place = PLACES.find(([begins]) => begins.test(operation));
  if (!place) return operation;
  const name = I18n.t(place[1]);
  // The names of the account operations have the verb in front.
  const [, verb, rest] = /^Iam(List|Get|Set|Create|Delete|Update|Reset|Remove|Clear|Confirm)?(.*)$/.exec(operation) ?? [null, null, operation];
  const tried = verb ?? rest;
  if (VIEWS.test(tried)) return I18n.t('audit.operation_view', { place: name });
  if (CHANGES.test(tried)) return I18n.t('audit.operation_change', { place: name });
  return name;
}
