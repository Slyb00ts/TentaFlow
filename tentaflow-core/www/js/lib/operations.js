// =============================================================================
// File: lib/operations.js
// Purpose: What a request of the protocol is about: the place in the console and
//          what was tried there. There are over a thousand of them, so they are
//          told apart by how their names begin and end. The audit log names a
//          refused operation this way, and a refusal says it to the person.
// Example: aboutOperation('serviceListRequest') -> { place: 'nav.services', tried: 'view' }
// =============================================================================

/** How a name begins -> the words the console uses for that place. The first match wins. */
const PLACES = [
  [/^Iam\w*Organization/, 'nav.organizations'],
  [/^(Iam|Sso|UsersList)/, 'nav.users'],
  [/^(Settings|Network|Tls|Environment|Storage|Takeout|Alerts)/, 'nav.settings'],
  [/^(Service|Container|Deploy|SuggestService|LocalModel)/, 'nav.services'],
  [/^(Catalog|Hub|Nim|Ngc|Engine)/, 'nav.catalog'],
  [/^Cluster/, 'nav.clusters'],
  [/^(Mesh|Sync|Baseline)/, 'nav.mesh'],
  [/^(Model|Alias|Rerank)/, 'nav.models'],
  [/^FlowApps/, 'nav.apps_home'],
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
  [/^(Legal|Compliance)/, 'nav.legal'],
  [/^Profiling/, 'nav.profiling_sessions'],
  [/^(Org|RoleCatalog)/, 'nav.org_structure'],
  [/^Token/, 'nav.analytics'],
  [/^Dashboard/, 'nav.dashboard'],
  [/^Audit/, 'nav.audit'],
  [/^Events/, 'nav.events'],
  [/^Chat/, 'nav.chat'],
  [/^Translate/, 'nav.translate'],
  [/^ImageApps/, 'image_app.new'],
  [/^(Addon|Apps)/, 'nav.addons'],
  [/^(ProviderAccount|MyOAuth)/, 'nav.my_accounts'],
  [/^Meeting/, 'apps.meeting.name'],
  [/^ProjectStudioService/, 'places.service_reports'],
  [/^ProjectStudio/, 'apps.projekty.name'],
  [/^CodeStudio/, 'apps.code-studio.name'],
  [/^MlStudio/, 'apps.ml-studio.name'],
  [/^Benchmark/, 'apps.benchmark-studio.name'],
  [/^TentaNas/, 'apps.tentanas.name'],
  [/^TentaQuant/, 'apps.tentaquant.name'],
  [/^Bus/, 'apps.tentabus.name'],
  [/^S3/, 's3.title'],
  [/^Tables/, 'apps.tables.name'],
  [/^Sla/, 'sla.title'],
  [/^Process(Task|UserTask|ManualTask)/, 'bpmn.my_work'],
  [/^Process/, 'places.processes'],
  [/^ExternalService/, 'external_services.title'],
  [/^RequestLog/, 'audit.tab_requests'],
  [/^Governance/, 'governance.protection'],
  [/^(Auth|MePreferences)/, 'nav.profile'],
  [/^Camera/, 'places.cameras'],
  [/^Vision/, 'places.vision'],
  [/^(Stream|SubscribeResume|VncTunnel|BrowserCapture)/, 'places.live'],
  [/^TentaVm/, 'places.virtual_machines'],
];

const VIEWS = /(List\w*|Get|Detail|Status|Overview|Catalog|Info|Browse|Search|Preview|Members|OnNode|Stats|Report|Read|Log|Logs|Sessions|Summary|Metrics\w*|Manifest|Presets|Usage|Versions|History|Progress|Rights|Identity|Topology|Capabilities|Download|Export|Tree|Grep|Diff|ServiceLoad)$/;
const CHANGES = /(Set\w*|Save|Create|Delete|Update|Upsert|Start|Stop|Cancel|Add|Remove|Revoke|Clear|Install|Uninstall|Grant|Commit|Run|Apply|Import|Migrate|Reset|Rotate|Pause|Resume|Decide|Approve|Reject|Deploy|Redeploy|Write|Rename|Destroy|Mount|Wipe|Assign|Unassign|Publish|Restore|Retry|Discard|Archive|Cleanup|Connect|Control|Toggle|Pin|Confirm|Finalize|Push|Sync|Merge|Command|Step|Take)$/;

/** The place (a key of the locales) and `view` or `change`; null where the name does not tell. */
export function aboutOperation(request) {
  const name = String(request).replace(/Request$/, '');
  const operation = name.charAt(0).toUpperCase() + name.slice(1);
  const place = PLACES.find(([begins]) => begins.test(operation))?.[1] ?? null;
  // The names of the account operations have the verb in front.
  const [, verb, rest] = /^Iam(List|Get|Set|Create|Delete|Update|Reset|Remove|Clear|Confirm)?(.*)$/.exec(operation) ?? [null, null, operation];
  const said = verb ?? rest;
  if (VIEWS.test(said)) return { place, tried: 'view' };
  return { place, tried: CHANGES.test(said) ? 'change' : null };
}
