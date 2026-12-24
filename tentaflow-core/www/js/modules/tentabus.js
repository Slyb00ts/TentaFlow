// =============================================================================
// File: modules/tentabus.js - the TentaBus screen shell (SUM/tentabus/
// PLAN-UI-20260923 U0–U2, mockups SUM/mockups/tentabus-20260923): breadcrumb,
// the TentaBus header card with the instance picker, the six underlined main
// tabs (Przegląd / Topiki / Odbiorcy / Nieprzetworzone / Wzory wiadomości /
// Kopie i nody) with their counters, the address (`#/tentabus?instance=…&tab=
// …&topic=…&section=…&group=…&gtopic=…&subject=…`, see modules/tentabus/
// routes.js) and the polling every tab reads. Przegląd, Topiki with a topic's
// page (Stan, Ustawienia, Nieprzetworzone, Partycje i kopie), Odbiorcy with a
// consumer's page (Stan, Miejsce czytania, Ustawienia), Nieprzetworzone
// wiadomości, Wzory wiadomości with a pattern's page and Kopie i nody live in
// modules/tentabus/*; a topic's page also carries Dostęp (its entries and the
// keys of outside systems).
//
// Every request names its instance (`BusEnvelope.instance_id`): `mount`
// resolves `state.instanceId` from `?instance=` (or the same-screen instance
// gate, never a guess) and every request goes through `requireInstanceId`.
// Controls that change something are gated on the server's own answer -
// `BusCapabilitiesRequest` for the instance, `TopicDetailResponse.access` on
// a topic's page - and fail closed until it arrives.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { setAttr, setText, patchHtml, setClass } from '/js/lib/dom-patch.js';
import { orgDisplayName } from '/js/lib/org-name.js';
import { fmtCount, fmtElapsed, fmtDuration, loadErrorKind, consumerLabel, contentKind, contentTypeLabel } from '/js/modules/tentabus/format.js';
import { MAIN_TABS, DEFAULT_TAB, DEFAULT_SECTION, TOPIC_SECTIONS, CONSUMER_SECTIONS, BRIDGE_SECTIONS, parseRoute, routeParams, carriedParams } from '/js/modules/tentabus/routes.js';
import { intoView } from '/js/modules/tentabus/navigation.js';
import { shellCounts, instanceNodes, userTopics, userRate, busHealth, busStatus } from '/js/modules/tentabus/model.js';
import { laggingReplicas, isLagging, lagSeriesKey, shortOfCopies } from '/js/modules/tentabus/alerts.js';
import { drawOverview, pushOverviewSample, CHART_WINDOW_SECS } from '/js/modules/tentabus/overview.js';
import { createStatsStream, STREAM_INTERVAL_MS } from '/js/modules/tentabus/stats-stream.js';
import { createStatsView } from '/js/modules/tentabus/stats.js';
import { createJournalView } from '/js/modules/tentabus/journal.js';
import { openScriptWindow, openJournalTableWindow } from '/js/modules/tentabus/journal-bridge.js';
import { openStatsExport } from '/js/modules/tentabus/stats-export.js';
import { withoutInternal } from '/js/modules/tentabus/stats-model.js';
import { openStatsSettings } from '/js/modules/tentabus/stats-settings.js';
import { drawSchemas, listText, compatLabel, schemaKind, schemaKindMismatchText, busRefusalText, busRefusalDetail } from '/js/modules/tentabus/schemas.js';
import { drawSchemaDetail, shareShownText, dismissCopyToast, binaryFieldTypes } from '/js/modules/tentabus/schema-detail.js';
import { judgedSchema } from '/js/modules/tentabus/hidden-notice.js';
import { addedNotice, keptSpellingsText, noticeToast, renameOutcome, renamedRuleRequest, openSchemaAdd, openSchemaVersion, openSchemaCompat, openSchemaDeprecate, openVersionDeprecate, openSchemaDelete } from '/js/modules/tentabus/schema-windows.js';
import { drawTopics } from '/js/modules/tentabus/topics.js';
import { openTopicCreator } from '/js/modules/tentabus/topic-creator.js';
import { openTopicDelete } from '/js/modules/tentabus/topic-delete.js';
import { openMessagePreview } from '/js/modules/tentabus/message-preview.js';
import { accessHere, drawTopicDetail, effectiveSection, topicDetailLoader } from '/js/modules/tentabus/topic-detail.js';
import { nodeEnvironment } from '/js/modules/tentabus/topic-environment.js';
import { protectableFormat, protectionState, protectionRefusal } from '/js/modules/tentabus/topic-protection.js';
import { whileShown } from '/js/lib/session-rights.js';
import { connectData, permission } from '/js/modules/governance/api.js';
import { problem } from '/js/modules/governance/widgets.js';
import { openSettingsWindow } from '/js/modules/tentabus/topic-settings.js';
import { subjectRows, keyRows, openAccessGrant, openAccessChange, openAccessRemove, openKeyIssue, openKeyRights, openKeyRevoke, openGoneKeyClear } from '/js/modules/tentabus/topic-access.js';
import { policyRows, topicFormat, fieldSource, previewAvailable } from '/js/modules/tentabus/topic-hiding.js';
import { openHidingAdd, openHidingChange, openHidingRemove } from '/js/modules/tentabus/topic-hiding-windows.js';
import { openHidingPreview } from '/js/modules/tentabus/hiding-preview.js';
import { openHashKeyRotate, rotatedNotice } from '/js/modules/tentabus/topic-hiding-key.js';
import { openLeaderTransfer, transferChoices, transferContext, LEADER_WAIT_MS, exclusive, askLeaders, overlayLeaderRows, fillPlan, openFillCopies } from '/js/modules/tentabus/partitions.js';
import { openRebalanceWindow, blockerText } from '/js/modules/tentabus/rebalance-window.js';
import { leaderReturnEnabled, leaderReturnKey, leaderReturnValue, leastLoadedNode, isOlderNode, markSilent } from '/js/modules/tentabus/leader-balance.js';
import { nodeLabel, nodeNameOnly, nodeTitle, nodeNamer, rememberNodes } from '/js/modules/tentabus/node-label.js';
import { drawReplication, collectFailovers } from '/js/modules/tentabus/replication.js';
import { drawConsumers, consumerKey, consumerRows } from '/js/modules/tentabus/consumers.js';
import { drawConsumerDetail, positionRows, consumerDlq } from '/js/modules/tentabus/consumer-detail.js';
import { loadConsumerSla } from '/js/modules/tentabus/consumer-sla.js';
import { readFlowList } from '/js/modules/sla/flow-list.js';
import { openOffsetMove, movedText } from '/js/modules/tentabus/offset-move.js';
import { drawUnprocessed, unprocessedRecord, unprocessedTopics, mergeNewest, retryAllPlan, topicConsumers, groupLabel, canRetry, messageName, receiversText, retryAllDoneNotice, atPartitionLeader, UNPROCESSED_PAGE, LIST_STEP } from '/js/modules/tentabus/unprocessed.js';
import { openUnprocessedView, openRetryOne, openDiscardOne, openRetryAll } from '/js/modules/tentabus/unprocessed-windows.js';
import { drawBridges } from '/js/modules/tentabus/bridges.js';
import { drawBridgeDetail } from '/js/modules/tentabus/bridge-detail.js';
import { openBridgeWizard } from '/js/modules/tentabus/bridge-wizard.js';
import { bridgeApi } from '/js/modules/tentabus/bridge-api.js';
import * as Bridge from '/js/modules/tentabus/bridge-model.js';
import { openConnectionWindow, openPasswordWindow, openCertificateWindow, openPauseWindow, openEnableWindow, openDeleteWindow, openTestWindow, openRouteWindow, openRouteRemoveWindow, openCursorMoveWindow, openTopicDeleteBlocked, openBridgeKeyDisableWindow } from '/js/modules/tentabus/bridge-windows.js';
import '/js/components/tf-breadcrumb.js';
import '/js/components/tf-button.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-table.js';
import '/js/components/tf-select.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-spinner.js';

const T = (key, params) => I18n.t(`tentabus.${key}`, params);

// `[native] package_id` (`src/bus/app-manifest.toml`) - filters the
// unified `appsListRequest` roster down to this package's own instances,
// same convention Flow Builder's `bus_instances` dynamic_enum source uses
// server-side (`flows_config.rs`).
const PACKAGE_ID = 'tentabus';

const REPLICA_POLL_MS = 10_000;
// The consumer page carries the SLA tiles, which the other SLA cards refresh every 5 s.
const CONSUMER_POLL_MS = 5000;
const TABS = MAIN_TABS;
const TAB_ICONS = { overview: 'gauge', stats: 'bar-chart', topics: 'share', groups: 'users', dlq: 'inbox', schemas: 'file-code', replication: 'branch', bridges: 'network', journal: 'database' };
// The mutually-exclusive views `#tb-panel` can show (six tabs, a topic's
// page, a consumer's page, a message pattern's page) - each gets its OWN
// persistent container (`ensureViewContainer`)
// so switching between them shows/hides existing DOM instead of tearing it
// down and rebuilding it, keeping scroll position, in-progress search text,
// table sort and focus intact across a tab switch.
const VIEW_SLOTS = ['overview', 'stats', 'topics', 'groups', 'dlq', 'schemas', 'detail', 'consumer', 'schema', 'replication', 'bridges', 'bridge', 'journal'];
const BRIDGE_POLL_MS = 5000;
// "Ponów wszystkie" republishes up to 500 messages one by one on the server.
const RETRY_ALL_TIMEOUT_MS = 120_000;
// =============================================================================
// Pure helpers - no DOM, no ApiBinary. Unit-tested from
// `tentabus.request-builders.test.js` by brace-extraction (services.js-style),
// since this module pulls in DOM-only custom-element imports at load time.
// =============================================================================

// W9 (SUM/tentabus/PLAN-APP-PLATFORM.md §3.1/§9i): every TentaBus request
// names its instance - there is no "current bus" once instances exist, and
// a silent default is exactly the cross-instance leak the platform forbids
// (`BusEnvelope`'s own doc, `tentaflow-protocol/src/bus.rs`). Every request
// builder in this file routes its `instanceId` through this one guard, so a
// call site that reaches the wire without `state.instanceId` set (screen
// not mounted with `?instance=`, or a stale detached call racing `unmount`)
// throws here instead of silently addressing whichever bus the server
// might default to.
function requireInstanceId(instanceId) {
  if (typeof instanceId !== 'string' || instanceId === '') {
    throw new Error('tentabus: request requires an instance id - screen not mounted with ?instance=');
  }
  return instanceId;
}

// `MessageBody::BusBody` wraps every answer in `BusEnvelope { instanceId,
// payload: BusPayload }`; the payload is an externally tagged enum, so the
// answer's fields sit under its variant name (`TopicListResponse`) and a
// field-less answer arrives as the bare variant string. Callers get the
// variant's own fields. A different variant than the request's counterpart
// is a protocol fault, never a silent empty answer.
async function busCall(kind, request, options) {
  const body = await ApiBinary.action(kind, request, options);
  const variant = kind.slice('bus'.length).replace(/Request$/, 'Response');
  if (body.payload === variant) return {};
  const reply = body.payload?.[variant];
  if (reply === undefined) throw new Error(`protocol error in ${kind}: unexpected bus reply`);
  return reply;
}

// An unprocessed-message action, sent on to the node that leads the partitions when the serving node does not.
function dlqCall(kind, request, options = {}) {
  return atPartitionLeader((targetNodeId) => busCall(kind, request, targetNodeId ? { ...options, targetNodeId } : options));
}

// Looks up one topic's row in `BusStatsSnapshotWire.topics` by name - `null`
// when the snapshot has not loaded yet or predates this topic (a brand-new
// topic can lag one poll behind `topics[]`, tor U task 3).
function findTopicStats(statsTopics, name) {
  return (Array.isArray(statsTopics) ? statsTopics : []).find((t) => t.topic === name) || null;
}

// The broker's internal `tf-*` consumer groups (the read-only probe) are
// not something an operator manages; the server already hides them and the
// topic's delete window leaves them out again.
function isInternalGroupId(groupId) {
  return typeof groupId === 'string' && groupId.startsWith('tf-');
}

// Per-partition paging cursor for the NEXT newest-first `DlqList` page
// (`partitions[]` + `fromOffsets`): EVERY partition carries its own
// `nextOffset` forward, also one with nothing left (`hasMore` false) -
// below that bound it has nothing waiting, so it stays exhausted. The server
// starts a partition missing from `fromOffsets` at its high watermark, so
// leaving an exhausted one out would list its newest messages again.
function buildFromOffsetsForNextPage(partitions) {
  return (Array.isArray(partitions) ? partitions : [])
    .map((p) => ({ partition: p.partition, offset: p.nextOffset }));
}

// Extracts the stable `bus.<code>` token `dispatch/bus.rs::map_bus_error`
// prefixes every error message with (PLAN §6.2: "błędy mapowane... ze
// stabilnymi kodami stringowymi"). Returns `null` when the message does not
// follow that convention (e.g. a transport-level error).
//
// NOT anchored at the start: the string this actually receives is the
// `Error` thrown by `binary-ws-client.js`'s pending-request rejection -
// `protocol error ${code}: ${message}` (e.g. "protocol error BadRequest:
// bus.invalid_topic_config: partitions must be 1-256, got 999") - so
// `bus.<code>` sits AFTER a "protocol error <Kind>: " prefix, never at
// index 0. A leading `^bus\.` anchor never matched that shape and silently
// disabled every one of the translated `tentabus.errors.*` codes (5 locales)
// plus the "no unprocessed message yet" branch of the unprocessed lists.
function busErrorCode(message) {
  const m = /\bbus\.([a-z0-9_]+)/.exec(String(message || ''));
  return m ? m[1] : null;
}

// Maps a thrown `ApiBinary` error to a translated, user-facing string. Falls
// back to the raw server message when no i18n entry exists for the code yet
// (`I18n.t` returns the lookup path itself on a miss - compared against here
// so an untranslated code degrades to information instead of a dotted key).
function mapBusErrorMessage(message, translate, nodeName = (id) => id) {
  const code = busErrorCode(message);
  if (code) {
    const key = `errors.${code}`;
    const translated = translate(key);
    if (translated !== `tentabus.${key}`) {
      // M2: `bus.not_leader` gets an extra "hint with the leader node" -
      // appended only when the server message actually names one
      // (`extractNotLeaderHint`'s doc) and only when this file's own
      // `errors.not_leader_hint` key resolved (the same miss-degrades-to-
      // nothing convention as the rest of this function, so a coordinator
      // who has not pasted the M2 i18n block yet gets the plain generic
      // message instead of a literal dotted key glued onto it).
      // The retry of an unprocessed message names the leader of the topic
      // partition it goes back to the same way.
      if (code === 'not_leader' || code === 'dlq_retry_source_not_leader') {
        const hintNode = extractNotLeaderHint(message);
        if (hintNode) {
          const hintText = translate('errors.not_leader_hint', { node: nodeName(hintNode) });
          if (hintText !== 'tentabus.errors.not_leader_hint') return `${translated} ${hintText}`;
        }
      }
      // A topic is not created while replication on this node has not started (its mesh did not come up).
      if (code === 'partition_unavailable' && /replication on this node has not started/.test(message)) {
        const waiting = translate('errors.replication_not_started');
        if (waiting !== 'tentabus.errors.replication_not_started') return waiting;
      }
      // A change of copies names the node whose version stops it.
      const outdated = code === 'replica_add_node_outdated' && /'([^']+)' holds a copy/.exec(message);
      if (outdated) return `${translated} ${translate('errors.replica_add_node_outdated_hint', { node: nodeName(outdated[1]) })}`;
      return translated;
    }
  }
  return String(message || translate('errors.generic'));
}

// =============================================================================
// State
// =============================================================================

// Fail-closed default when `BusCapabilitiesRequest` has not resolved yet or
// errors out - every gated control stays hidden rather than guessing "yes"
// (tor U task 5; mirrors the earlier `me.role === 'admin'` guess it replaces,
// but erring the opposite direction on failure).
const NO_CAPABILITIES = { canRead: false, canWrite: false, canAdmin: false, isSiteAdmin: false, orgId: '', orgName: null };

/** The organization the instance answers for, by the name the reader sees; `null` while unknown. */
function capabilityOrgName() {
  const { orgId, orgName } = state.capabilities || {};
  return orgName ? orgDisplayName(orgId, orgName) : null;
}

// `busCall('busCapabilitiesRequest')` resolves to `{ capabilities: { canRead,
// canWrite, canAdmin, isSiteAdmin, ... } }` (`BusPayload::CapabilitiesResponse
// { capabilities: BusCapabilitiesWire }`), not to the capabilities object
// itself. Reading it flat yields `undefined` for every field, so every
// `canAdmin()`/`isSiteAdmin()` check fails closed and hides "Nowy topik",
// edit/delete and moving leadership for EVERY user including a site admin.
// `isSiteAdmin` gates only the keys of outside systems on a topic's Dostęp:
// issuing, changing and revoking a key is the server administrator's (see
// `canAdmin` for everything else).
function unwrapCapabilities(resp) {
  if (resp && typeof resp === 'object') {
    if (resp.capabilities && typeof resp.capabilities === 'object') return resp.capabilities;
    if (typeof resp.canAdmin === 'boolean') return resp;
  }
  return NO_CAPABILITIES;
}

// =============================================================================
// Replication requests (`ReplicaListResponse{nodes,partitions,failovers}`,
// `LeaderTransferRequest`).
// =============================================================================

// `topic` omitted (`undefined`, not `''`) asks for the whole instance - the
// node roster and the leadership changes; a topic name adds its partitions.
function buildReplicaListRequest(instanceId, topic) {
  return { instanceId: requireInstanceId(instanceId), topic: topic || undefined };
}

// "Przenieś prowadzenie" request builder.
function buildLeaderTransferRequest(instanceId, topic, partition, targetNodeId) {
  return { instanceId: requireInstanceId(instanceId), topic, partition: Number(partition), targetNodeId };
}

// `bus.not_leader`'s server message MAY carry the current leader's node id
// inline (the exact wording is `dispatch/bus.rs::map_bus_error`'s choice,
// fala 2/agent S - not fixed when this file was written), e.g. "...
// current leader is gcm-core-01" or "leader_node_id=gcm-core-01". This is a
// best-effort regex, not a structured field read: no match degrades to
// `null` (the generic translated message, no hint appended) rather than
// throwing or fabricating a node id.
// `(?<![a-zA-Z_])` guards against matching the "leader" INSIDE "not_leader"
// itself (`bus.not_leader`'s own error code is always a prefix of this exact
// message) - without it, the code's own name would always "win" as the
// first regex match and shadow a real hint appearing later in the string.
function extractNotLeaderHint(message) {
  const m = /(?<![a-zA-Z_])leader[_ ]?(?:node[_ ]?id)?\s*(?:is)?\s*[:=]?\s*["']?([a-zA-Z0-9._-]{2,})["']?/i.exec(String(message || ''));
  return m ? m[1] : null;
}

// The node a refusal names: a node this page knows by its name, a bare node id by its short form, anything else as it came.
function hintNodeName(hint) {
  const nodes = state.shell?.nodes || [];
  if (nodes.some((n) => n.nodeId === hint) || /^[0-9a-f]{16,}$/i.test(hint)) return nodeNamer(nodes)(hint);
  return hint;
}

const state = {
  // W9 (SUM/tentabus/PLAN-APP-PLATFORM.md §6.1): the instance this mount is
  // addressing (`tentabus-<8hex>`) and its display label for the header,
  // both resolved once in `mount(params)` from `?instance=` / the instance
  // gate below - `null` only while `resolveInstanceGate` has not settled or
  // resolved to the gate (picker/empty state) itself.
  instanceId: null,
  instanceLabel: '',
  capabilities: NO_CAPABILITIES,
  // The platform role: the automatic-return switch is a platform setting, changed by the platform administrator only.
  platformAdmin: false,
  // Whether the reader manages the organization's data protection (`compliance.policy.manage`): nobody else learns of its rules.
  managesProtection: false,
  // The anonymization rules of this instance and whether this node can run them - see `loadProtection`; `null` until they answer.
  protection: null,
  // The switch's update is in flight: a poll must not put the old value back.
  leaderReturnPending: false,
  // This node's environment (Dev, Test, Prod): it serves only the topics of its own. '' until it is known.
  nodeEnvironment: '',
  tab: DEFAULT_TAB,
  view: null, // null | { kind: 'topic-detail', name, section } | { kind: 'consumer-detail', group, topic, section } | { kind: 'schema-detail', subject }

  topics: [],
  topicsLoaded: false,
  // Reads of the copies started so far, whatever the instance (`replicaTurn`).
  replicaTurns: 0,
  // The last failed topic-list load (Topiki shows it), `null` after a success.
  topicsError: null,
  // "Utworzono topik …" / "Usunięto topik …" above the list, until the tab is left.
  topicsNotice: null,

  stats: null,
  // The statistics stream of this mount and the Statystyki tab that reads it.
  statsStream: null,
  statsView: null,
  journalView: null,

  // `TopicDetailResponse` of the open topic (config, partitions, access,
  // administrators), `null` until it answers; the failed load, if any.
  detail: null,
  detailError: null,
  // "Zapisano …" / "Przeniesiono prowadzenie" over the section it concerns
  // (`{ section, title, text }`), until the reader moves to another section.
  detailNotice: null,
  // The open topic's Dostęp - see `freshAccess`.
  access: freshAccess(),
  // The open topic's Ukrywanie danych - see `freshHiding`.
  hiding: freshHiding(),
  topicJournal: freshTopicJournal(),
  // Whether the pattern the open topic checks with holds a refused character - see `loadSchemaProblem`.
  schemaCheck: { topic: null, key: null, problem: null },
  // Partitions whose leadership was moved from this page: marked "zmieniono
  // przed chwilą" and not offered again until the reader refreshes. Numbers
  // on a topic's page, `topic:partition` on Kopie i nody.
  justMoved: new Set(),
  replicationNotice: null,

  // `GroupListResponse.groups`, `null` until it answers, and the failed load.
  groups: null,
  groupsError: null,
  // The open consumer's page: `{ detail, topicDetail, dlq, samples }` once
  // its first answer landed, the failed load, the note over the section it
  // concerns, the partitions whose reading place was just moved (marked and
  // not offered again until "Odśwież"), and a pause/resume in flight.
  consumer: null,
  consumerError: null,
  consumerNotice: null,
  consumerMoved: new Set(),
  consumerBusy: false,

  // Nieprzetworzone wiadomości - see `freshUnprocessed`.
  unprocessed: freshUnprocessed(),

  // "Dodano wzór …" / "Usunięto wzór …" above the pattern list, until the tab is left.
  schemasNotice: null,
  // The open pattern's page - see `freshSchemaPage`.
  schema: freshSchemaPage(),
  // A new version the server refused, per pattern, so "Nowa wersja" reopens
  // with it instead of the newest version's text.
  schemaDrafts: new Map(),

  // What the frame (header card, tab counters) and Przegląd read beside the
  // stats snapshot - see `freshShellState`.
  shell: freshShellState(),
  // Mostki (TB-07): the list, the open bridge and the notice over them.
  bridges: freshBridges(),
  bridge: freshBridge(),
  // The details of the bridges a topic's page names (their routes), by bridge id.
  bridgeDetails: new Map(),
};

// The unprocessed messages the tab and a topic's section show: per topic its
// newest pages (`null` while the first one loads; `{ records, hasMore,
// partitions, error }`), and what the reader may do there (`{ canAdmin,
// adminLabels, maxAttempts }` from the topic's own answer); the rows each
// list shows, and the note over the tab.
function freshUnprocessed() {
  return { byTopic: new Map(), access: new Map(), asked: new Map(), shown: LIST_STEP, sectionShown: LIST_STEP, notice: null };
}

// The open topic's entries (`AclList`, `null` until they answer) and the
// general keys with their scopes (asked only for the server administrator,
// `null` until they answer), each with its failed load.
function freshAccess(topic = null) {
  return { topic, acl: null, everyTopic: [], aclError: null, keys: null, keysError: null };
}

// The open topic's rules (`FieldPolicyList`, `null` until they answer) with
// the failed load, and the pattern its fields are read from: `{ subject,
// version, text }`, `{ failed: true }` when it could not be read, `null` for
// a topic without one; `schemaFor` names the pattern it was read for and
// `schemaSettled` says that the read is over; `hashKey` is the organization's
// hash key as `FieldHashKeyInfo` reports it (`{ info, error }`, only asked for
// the instance administrator, `null` until it answers).
function freshHiding(topic = null) {
  return { topic, policies: null, policiesError: null, schema: null, schemaFor: null, schemaSettled: false, hashKey: null };
}

// The open pattern's versions (`null` until they answer) and the failed
// load, the version whose text the page shows (`{ version, text, error }`;
// `version` null = the one topics check with), the version the reader asked
// for, and the note over the page.
// The journal bridges a topic may be recorded in, with the state of the content rule of each bridge's key (`LogSources`).
function freshTopicJournal(topic = null) {
  return { topic, sources: null, error: '', denied: false };
}

function freshSchemaPage() {
  return { versions: null, error: null, shown: null, selected: null, notice: null };
}

// `null` = that source has not answered yet (the figure is left out), never
// a guessed zero.
function freshBridges() {
  return { list: null, blockers: [], error: null, denied: false, prev: new Map(), rates: new Map(), starting: new Map(), notice: null, loaded: false };
}

function freshBridge(name = null) {
  return { name, id: null, detail: null, status: null, history: null, journal: null, policies: new Map(), error: null, notice: null, loading: false };
}

function freshShellState() {
  return {
    instances: [],
    version: null,
    subjects: null,
    subjectsError: null,
    statsAt: 0,
    // The overview (header, tabs, Przegląd) and the live question of
    // Statystyki come and go stale on their own (`stats-stream.js`).
    statsError: null,
    liveError: null,
    // Nodes whose figures the last statistics event lacks.
    statsMissing: [],
    ratePoints: [],
    nodes: null,
    replicaTopics: null,
    // Whether the last read of the copies failed, for the instance or for a topic the user may read.
    replicasUnread: false,
    // The read of the copies that wrote last (`replicaTurn`).
    replicaTurn: 0,
    // Whether bus replication runs on this node (`ReplicaListResponse.replication`), `null` from an older node.
    replication: null,
    failovers: [],
    // Whether a node's entries are missing from `failovers` (it did not answer or was not reachable yet).
    failoversIncomplete: false,
    // The leaders' own replica lists of the last poll (`Map` topic → leaderId → rows, see `askLeaders`).
    leaderAnswers: new Map(),
    replicaLags: [],
    // The switch of the automatic return of topics to their preferred node: `null` until the settings were read.
    leaderReturn: null,
    // When this page saw each node answer again after it had not (`Map` nodeId → ms); a node it has always seen answering has none.
    reachableSince: new Map(),
    lagSeries: new Map(),
    replicaPoll: null,
  };
}

// `canAdmin` gates every instance-level change: creating and deleting topics
// and moving a partition's leadership from Kopie i nody. It is `bus.admin` in the instance matrix AND the org
// Admin role - what every such handler's `gate_admin` checks - and fails
// closed before `busCapabilitiesRequest` answers. A topic's page, a consumer
// (pause, resume, moving its reading place), its list row and the retry and
// discard of a topic's unprocessed messages gate on the topic's own
// administration instead, which also honours the topic's ACL.
function canAdmin() {
  return state.capabilities?.canAdmin === true;
}

// =============================================================================
// Instance resolution (W9, SUM/tentabus/PLAN-APP-PLATFORM.md §6.1) - reads
// the instance to address from the Router's `?instance=` query param
// (`app.js:479`'s already-established convention for a native app's own
// route). `mount(params)` calls this ONCE before anything else touches the
// wire; nothing below ever re-derives it mid-session, which is also what
// keeps a leaked poll from ever crossing instances after a tab switch or
// drill-down (those never call `Router.navigate` - see `setTab`/
// `renderTopicDetail` - so the URL's `?instance=` is never at risk of being
// silently dropped the way Code Studio's own hash scheme drops it).
// =============================================================================

/** Every enabled TentaBus instance visible to the caller, `{ addonId, title }[]`. */
async function fetchTentaBusInstances() {
  let apps = [];
  try {
    apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' });
  } catch {
    return [];
  }
  return (Array.isArray(apps) ? apps : [])
    .filter((a) => a.packageId === PACKAGE_ID)
    .map((a) => ({
      addonId: String(a.addonId ?? ''),
      title: String((a.titleKey && I18n.t(a.titleKey)) || a.title || a.addonId || ''),
      enabled: a.enabled !== false,
    }))
    .filter((a) => a.addonId);
}

/**
 * Resolves which instance this mount addresses. Never guesses: a
 * `requestedId` that names a real instance always wins (even a disabled
 * one - the screen opens and its own requests then fail through the normal
 * error-toast path, exactly as they would if the instance were disabled
 * mid-session); otherwise exactly one ENABLED instance auto-enters, several
 * render the same-screen chooser, and zero render the empty state - per
 * `PLAN-APP-PLATFORM.md §6.1`.
 */
async function resolveInstanceGate(requestedId) {
  const instances = await fetchTentaBusInstances();
  if (requestedId) {
    const named = instances.find((a) => a.addonId === requestedId);
    if (named) return { target: named, instances };
    // The URL named an instance that does not exist (uninstalled since the
    // link was made, or simply wrong). Falling through to the
    // single-enabled-instance shortcut below would silently open a
    // DIFFERENT instance under the requested one's URL - the critic hit
    // exactly this via a sidebar entry left behind after an uninstall, and
    // saw `prod`'s data under `?instance=<test's id>`. An explicit request
    // that cannot be honoured must never be answered with another
    // instance's data, so stop here regardless of how many are enabled.
    return { target: null, instances, unknownRequestedId: requestedId };
  }
  const enabled = instances.filter((a) => a.enabled);
  if (enabled.length === 1) return { target: enabled[0], instances };
  return { target: null, instances };
}

// Shown only when the address names no instance (or one that does not
// exist) and there is not exactly one to open: the same header card as the
// screen itself, then one row per instance. The screen's own picker takes
// over as soon as one is open.
function renderInstanceGate(instances, unknownRequestedId = null, carried = {}) {
  const root = byId('tb-root');
  if (!root) return;
  const enabled = instances.filter((a) => a.enabled);
  let hint = T('instance_picker_hint');
  if (unknownRequestedId) hint = T('instance_picker_unknown', { id: unknownRequestedId });
  else if (!enabled.length) hint = T('instance_picker_empty');
  const body = enabled.length === 0
    ? `<tf-empty-state icon="apps" title="${escapeAttr(T('title'))}" message="${escapeAttr(hint)}">
        <tf-button variant="secondary" id="tb-instance-goto-apps">${escapeHtml(I18n.t('nav.apps_home'))}</tf-button>
      </tf-empty-state>`
    : `<div class="tb-instance-list">${enabled.map((a) => `
        <div class="tb-instance-row" role="link" tabindex="0" data-instance="${escapeAttr(a.addonId)}">
          <span class="tb-instance-ico">${sprite('broadcast')}</span>
          <span class="tb-instance-row-title">${escapeHtml(a.title)}</span>
          ${sprite('chevron-right')}
        </div>`).join('')}
      </div>`;
  root.innerHTML = `
    <tf-breadcrumb class="tb-crumbs"><tf-breadcrumb-item current>${escapeHtml(T('title'))}</tf-breadcrumb-item></tf-breadcrumb>
    <div class="tf-detail-header tb-app-head">
      <div class="big-ico">${sprite('broadcast')}</div>
      <div class="d-meta">
        <div class="d-name">${escapeHtml(T('title'))}</div>
        <div class="d-sub">${escapeHtml(T('subtitle'))}</div>
      </div>
    </div>
    <div class="section-card">
      ${enabled.length ? `<div class="section-sub">${escapeHtml(hint)}</div>` : ''}
      ${body}
    </div>
  `;
  root.querySelector('#tb-instance-goto-apps')?.addEventListener('click', () => Router.navigate('apps-home'));
  const open = (el) => Router.navigate('tentabus', { instance: el.dataset.instance, ...carried });
  root.querySelectorAll('.tb-instance-row').forEach((el) => {
    el.addEventListener('click', () => open(el));
    el.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); open(el); } });
  });
}

// =============================================================================
// Screen shell (render/mount/unmount contract, wzór analytics.js:542)
// =============================================================================

const TentaBusScreen = {
  get title() { return state.instanceLabel || T('title'); },

  render() {
    return '<div id="tb-root" class="tb-root"></div>';
  },

  async mount(params = {}) {
    const route = parseRoute(params);
    const { target, instances, unknownRequestedId } = await resolveInstanceGate(route.instance);
    if (!target) {
      state.instanceId = null;
      state.instanceLabel = '';
      renderInstanceGate(instances, unknownRequestedId || null, carriedParams(route));
      return;
    }
    state.instanceId = target.addonId;
    state.instanceLabel = target.title;
    state.shell.instances = instances.filter((a) => a.enabled || a.addonId === target.addonId);
    state.tab = route.tab;

    try {
      state.capabilities = unwrapCapabilities(await busCall('busCapabilitiesRequest', { instanceId: requireInstanceId(state.instanceId) }));
    } catch {
      state.capabilities = NO_CAPABILITIES;
    }
    const me = await ApiBinary.one('authMeRequest').catch(() => null);
    state.platformAdmin = String(me?.role ?? '').toLowerCase() === 'admin';
    state.managesProtection = permission(me, 'policy.manage');
    const root = byId('tb-root');
    if (!root) return;
    root.innerHTML = shellHtml();
    wireShell(root);
    whileShown(root, me, ['compliance.policy.manage'], (reader) => {
      state.managesProtection = permission(reader, 'policy.manage');
      state.protection = null;
      protectionTurn += 1;
      loadProtection();
      renderPanel();
    });

    // Before the first draw: the statistics tab hands its question to the
    // stream while it is drawn.
    startLiveData();
    renderPanel();
    if (route.topic) {
      openTopicDetail(route.topic, route.section);
      if (route.corr || route.offset != null) openTopicPreview(route.topic, { correlation: route.corr, partition: route.partition, from: route.offset });
    } else if (route.group && route.groupTopic) openConsumer(route.group, route.groupTopic, route.section);
    else if (route.subject) openSchema(route.subject);
    else if (route.bridge) openBridge(route.bridge, route.section);
    loadShellMeta();
    // Task 3: groups load together with topics so every counter reads the
    // same lists regardless of which tab is open first.
    await Promise.all([loadTopics(), loadGroups(), loadBridges()]);
  },

  unmount() {
    // Stopping the polls BEFORE anything else is what keeps one instance's
    // numbers out of the next mount: a leaked timer would keep firing against
    // `state.instanceId`, which the lines below repoint.
    stopLiveData();
    state.instanceId = null;
    state.instanceLabel = '';
    state.capabilities = NO_CAPABILITIES;
    state.tab = DEFAULT_TAB;
    state.view = null;
    state.topics = [];
    state.topicsLoaded = false;
    state.topicsError = null;
    state.topicsNotice = null;
    state.stats = null;
    state.detail = null;
    state.detailError = null;
    state.detailNotice = null;
    state.access = freshAccess();
    accessTurn += 1;
    state.managesProtection = false;
    state.protection = null;
    protectionTurn += 1;
    state.justMoved = new Set();
    state.replicationNotice = null;
    state.groups = null;
    state.groupsError = null;
    closeConsumer();
    state.schemasNotice = null;
    state.schema = freshSchemaPage();
    state.schemaDrafts = new Map();
    subjectsTurn += 1;
    newVersionOpening = false;
    state.unprocessed = freshUnprocessed();
    unprocessedTurns.clear();
    unprocessedLoads.clear();
    state.bridges = freshBridges();
    state.bridge = freshBridge();
    state.bridgeDetails = new Map();
    bridgeTurn += 1;
    state.shell = freshShellState();
  },
};

// =============================================================================
// Screen shell (T01 frame): breadcrumb, the TentaBus header card, the six
// underlined main tabs with their counters, and the tab body. Built ONCE per
// mount; every later change patches it in place (`paintShell`), so a poll
// never rebuilds the header, the tab strip or the instance picker.
// =============================================================================

function shellHtml() {
  return `
    <tf-breadcrumb class="tb-crumbs" id="tb-crumbs"></tf-breadcrumb>
    <div class="tf-detail-header tb-app-head">
      <div class="big-ico">${sprite('broadcast')}</div>
      <div class="d-meta">
        <div class="d-name">${escapeHtml(T('title'))} <span id="tb-head-chips" class="tb-head-chips"></span></div>
        <div class="d-sub" id="tb-head-sub"></div>
        <div class="d-badges" id="tb-head-badges"></div>
      </div>
      <div class="d-actions">
        <tf-select id="tb-instance-select" prefix="${escapeAttr(T('shell.instance'))}"></tf-select>
        <tf-button variant="secondary" icon="refresh" id="tb-refresh">${escapeHtml(T('shell.refresh'))}</tf-button>
      </div>
    </div>
    <tf-tabs id="tb-tabs" variant="underline" scroll-align="center" scroll-arrows value="${escapeAttr(state.tab)}">
      ${MAIN_TABS.map((id) => `<tf-tab id="${id}" icon="${TAB_ICONS[id]}">${escapeHtml(T(`shell.tabs.${id}`))}</tf-tab>`).join('')}
    </tf-tabs>
    <div id="tb-panel" class="tb-panel"></div>
  `;
}

// A tab picked on the strip or the breadcrumb is a step Back undoes, like a
// move from a card (owner decision 27.11); repaints still only rewrite.
const pickTab = intoView((action) => setTab(action.tab), Router);

function wireShell(root) {
  root.querySelector('#tb-tabs')?.addEventListener('change', (e) => {
    const id = e.detail?.value;
    if (id && TABS.includes(id)) pickTab({ kind: 'tab', tab: id });
  });
  const select = root.querySelector('#tb-instance-select');
  select.setOptions(state.shell.instances.map((a) => ({ value: a.addonId, label: a.title })), state.instanceId);
  select.addEventListener('change', (e) => {
    const next = e.detail?.value;
    if (next && next !== state.instanceId) Router.navigate('tentabus', { instance: next });
  });
  root.querySelector('#tb-refresh')?.addEventListener('click', () => refreshAll());
  const crumbs = root.querySelector('#tb-crumbs');
  crumbs.addEventListener('click', (e) => {
    const link = e.target.closest('a.tf-breadcrumb-item');
    if (!link) return;
    e.preventDefault();
    const links = [...crumbs.querySelectorAll('a.tf-breadcrumb-item')];
    const acts = [...crumbs.querySelectorAll('tf-breadcrumb-item')].filter((i) => !i.hasAttribute('current')).map((i) => i.dataset.crumb || '');
    const act = acts[links.indexOf(link)];
    if (act && TABS.includes(act)) pickTab({ kind: 'tab', tab: act });
  });
}

// The one breadcrumb: TentaBus › <instance> › <tab> › <topic>. Rewritten only
// when its items change (navigation), never by a poll.
function paintCrumbs() {
  const bar = byId('tb-crumbs');
  if (!bar) return;
  const href = (params) => `#/tentabus?${new URLSearchParams(routeParams({ instance: state.instanceId, ...params })).toString()}`;
  const items = [{ label: T('title'), act: 'overview', href: href({ tab: DEFAULT_TAB }) }];
  const onOverview = state.tab === DEFAULT_TAB && !state.view;
  items.push(onOverview ? { label: state.instanceLabel } : { label: state.instanceLabel, act: 'overview', href: href({ tab: DEFAULT_TAB }) });
  if (!onOverview) {
    const tabLabel = T(`shell.tabs.${state.tab}`);
    if (state.view?.kind === 'topic-detail') {
      items.push({ label: tabLabel, act: 'topics', href: href({ tab: 'topics' }) });
      items.push({ label: state.view.name });
    } else if (state.view?.kind === 'consumer-detail') {
      items.push({ label: tabLabel, act: 'groups', href: href({ tab: 'groups' }) });
      // The page's own title once loaded: a key's group by its key, not its raw `k:<id>` name.
      items.push({ label: state.consumer?.detail ? consumerLabel(Bridge.groupsWithBridgeLabels([state.consumer.detail], bridgesWithRoutes())[0]) : groupLabel(state.view.group, bridgesWithRoutes(), state.stats?.groups) });
    } else if (state.view?.kind === 'schema-detail') {
      items.push({ label: tabLabel, act: 'schemas', href: href({ tab: 'schemas' }) });
      items.push({ label: state.view.subject });
    } else if (state.view?.kind === 'bridge-detail') {
      items.push({ label: tabLabel, act: 'bridges', href: href({ tab: 'bridges' }) });
      items.push({ label: state.view.name });
    } else {
      items.push({ label: tabLabel });
    }
  }
  const html = items.map((it) => (it.act
    ? `<tf-breadcrumb-item href="${escapeAttr(it.href)}" data-crumb="${escapeAttr(it.act)}">${escapeHtml(it.label)}</tf-breadcrumb-item>`
    : `<tf-breadcrumb-item current>${escapeHtml(it.label)}</tf-breadcrumb-item>`)).join('');
  if (bar.__tbCrumbs === html) return;
  bar.__tbCrumbs = html;
  bar.querySelectorAll('tf-breadcrumb-item').forEach((i) => i.remove());
  const tpl = document.createElement('template');
  tpl.innerHTML = html;
  bar.insertBefore(tpl.content, bar.firstChild);
  if (bar._nav && typeof bar._render === 'function') bar._render();
}

// The address names the view (instance, tab, open topic and its section, or
// consumer) through
// the router's own `replaceParams`: no history entry per click, and the
// router's notion of the current params stays true for a language repaint.
// A move INTO another view (a tab picked on the strip or the breadcrumb, a
// card, an alert or a link) is the exception: `intoView` gives it a single
// history entry (see navigation.js).
function syncLocation() {
  if (!state.instanceId) return;
  // An address the reader has just typed or pasted, which the router has not
  // handled yet, differs from the one it last wrote: a repaint must not write
  // over it, or the router never sees the move.
  const key = (params) => new URLSearchParams(Object.entries(params || {}).sort()).toString();
  const inBar = Router.fromHash();
  if (inBar && key(inBar.params) !== key(Router.currentParams())) return;
  const consumer = state.view?.kind === 'consumer-detail' ? state.view : null;
  let section = null;
  if (state.view?.kind === 'topic-detail') section = currentSection();
  else if (consumer) section = consumer.section;
  else if (state.view?.kind === 'bridge-detail') section = state.view.section;
  Router.replaceParams(routeParams({
    instance: state.instanceId,
    tab: state.tab,
    topic: state.view?.kind === 'topic-detail' ? state.view.name : null,
    section,
    group: consumer?.group || null,
    groupTopic: consumer?.topic || null,
    subject: state.view?.kind === 'schema-detail' ? state.view.subject : null,
    bridge: state.view?.kind === 'bridge-detail' ? state.view.name : null,
  }));
}

// The chip of a bus that answers (`busStatus`): replication that does not run, a node that does not answer,
// missing copies or a copy still catching up is never a plain "Działa".
function statsStatus(health) {
  const { replication, replicaTopics, replicasUnread } = state.shell;
  const { tone, key, count } = busStatus({ health, replication, replicaTopics, replicasUnread });
  return { tone, label: T(`shell.status_${key}`, count == null ? {} : { count: fmtCount(count), n: count }) };
}

// Header card, tab counters and the stale state - everything a poll moves in
// the frame. Each figure is left out until its source has answered.
function paintShell() {
  const root = byId('tb-root');
  if (!root || !byId('tb-head-chips')) return;
  const sh = state.shell;
  const listedNodes = shellNodes();
  const counts = shellCounts({ stats: state.stats, topicList: state.topicsLoaded ? state.topics : null, subjects: sh.subjects, nodes: listedNodes });
  const errorKind = sh.statsError ? loadErrorKind(sh.statsError) : null;
  const stale = Boolean(state.stats && errorKind);
  const health = busHealth(listedNodes, sh.replicaLags);
  let status;
  if (errorKind === 'denied') status = { tone: 'warn', label: T('shell.status_denied') };
  else if (errorKind === 'outdated') status = { tone: 'err', label: T('shell.status_outdated') };
  else if (errorKind) status = { tone: 'err', label: T('shell.status_lost') };
  else if (state.stats) status = statsStatus(health);
  else status = { tone: 'neutral', label: T('shell.loading') };
  patchHtml(byId('tb-head-chips'), [
    `<tf-chip size="sm" variant="outline" dot data-role="status"></tf-chip>`,
    counts.nodes != null ? `<tf-chip size="sm" variant="outline" status="info" icon="branch" data-role="nodes"></tf-chip>` : '',
    sh.version ? `<tf-chip size="sm" variant="outline" status="neutral" data-role="version"></tf-chip>` : '',
  ].join(''));
  const chips = byId('tb-head-chips');
  setAttr(chips.querySelector('[data-role="status"]'), 'status', status.tone);
  setAttr(chips.querySelector('[data-role="status"]'), 'label', status.label);
  const nodesChip = chips.querySelector('[data-role="nodes"]');
  const someDown = counts.nodes != null && health.down > 0;
  setAttr(nodesChip, 'status', someDown ? 'warn' : 'info');
  setAttr(nodesChip, 'label', counts.nodes == null ? null
    : someDown ? T('shell.chip_nodes_partial', { up: fmtCount(health.up), total: fmtCount(health.total), n: health.total })
      : T('shell.chip_nodes', { count: fmtCount(counts.nodes), n: counts.nodes }));
  setAttr(chips.querySelector('[data-role="version"]'), 'label', sh.version ? T('shell.chip_version', { v: sh.version }) : null);

  const now = Date.now();
  const age = sh.statsAt ? fmtElapsed(now - sh.statsAt) : null;
  setText(byId('tb-head-sub'), [
    T('shell.meta_instance', { name: state.instanceLabel }),
    age ? T(stale ? 'shell.meta_stale' : 'shell.meta_refreshed', { ago: age }) : null,
  ].filter(Boolean).join(' · '));

  const badges = byId('tb-head-badges');
  patchHtml(badges, [
    counts.topics != null ? '<tf-chip size="sm" variant="outline" status="accent" icon="share" data-role="topics"></tf-chip>' : '',
    counts.dlq != null ? '<tf-chip size="sm" variant="outline" status="neutral" icon="inbox" data-role="dlq"></tf-chip>' : '',
    counts.schemas != null ? '<tf-chip size="sm" variant="outline" status="neutral" icon="file-code" data-role="schemas"></tf-chip>' : '',
    listedNodes?.length ? '<tf-chip size="sm" variant="outline" status="info" icon="cpu" data-role="node-list"></tf-chip>' : '',
  ].join(''));
  setAttr(badges.querySelector('[data-role="topics"]'), 'label', counts.topics != null ? T('shell.badge_topics', { count: fmtCount(counts.topics), n: counts.topics }) : null);
  const dlqBadge = badges.querySelector('[data-role="dlq"]');
  setAttr(dlqBadge, 'label', counts.dlq != null ? T('shell.badge_dlq', { count: fmtCount(counts.dlq), n: counts.dlq }) : null);
  setAttr(dlqBadge, 'status', counts.dlq ? 'warn' : 'neutral');
  setAttr(badges.querySelector('[data-role="schemas"]'), 'label', counts.schemas != null ? T('shell.badge_schemas', { count: fmtCount(counts.schemas), n: counts.schemas }) : null);
  const nodeList = badges.querySelector('[data-role="node-list"]');
  setAttr(nodeList, 'label', listedNodes?.length ? T('shell.badge_nodes', { list: listedNodes.map(nodeLabel).join(' · ') }) : null);
  // A node named by its short id: the full ids, one per line.
  setAttr(nodeList, 'title', (listedNodes || []).filter(nodeTitle).map((n) => `${nodeLabel(n)}: ${nodeTitle(n)}`).join('\n') || null);
  setClass(badges, 'is-stale', stale);

  const select = byId('tb-instance-select');
  setAttr(select, 'dot', status.tone === 'neutral' ? null : status.tone);

  const tabs = byId('tb-tabs');
  if (tabs) {
    setClass(tabs, 'is-stale', stale);
    const tabCount = { topics: counts.topics, groups: counts.groups, dlq: counts.dlq, schemas: counts.schemas, replication: counts.nodes, bridges: state.bridges.list ? state.bridges.list.length : null };
    for (const [id, value] of Object.entries(tabCount)) {
      setAttr(tabs.querySelector(`tf-tab#${id}`), 'count', value != null ? fmtCount(value) : null);
    }
  }
}

// The nodes the screens show: what the replica list names, but not the one-node (or no-node) list of an instance without a topic,
// which differs from node to node.
function shellNodes() {
  return state.topicsLoaded ? instanceNodes(state.shell.nodes, state.topics) : state.shell.nodes;
}

// Navigation, crumbs and the address follow every view change; the header
// counters follow every data change.
function paintFrame() {
  const tabs = byId('tb-tabs');
  if (tabs && tabs.getAttribute('value') !== state.tab) tabs.value = state.tab;
  paintCrumbs();
  syncLocation();
  paintShell();
}

// Version (from the platform's addon registry: the bus does not know its own
// package version) and the message-pattern list behind the "wzory" counter.
async function loadShellMeta() {
  const instanceId = state.instanceId;
  ApiBinary.list('addonsListRequest', { arrayKey: 'addons' }).then((addons) => {
    if (state.instanceId !== instanceId) return;
    const row = (addons || []).find((a) => a.addonId === instanceId);
    state.shell.version = row?.version ? String(row.version) : null;
    paintShell();
  }, () => {});
  await loadSubjects();
}

// Only the newest answer lands: a list asked before a change must not paint
// over the one asked after it.
let subjectsTurn = 0;

async function loadSubjects() {
  const instanceId = state.instanceId;
  const turn = ++subjectsTurn;
  const current = () => state.instanceId === instanceId && subjectsTurn === turn;
  try {
    const subjects = (await busCall('busSchemaSubjectListRequest', { instanceId: requireInstanceId(instanceId) })).subjects;
    if (!current()) return;
    state.shell.subjects = subjects || [];
    state.shell.subjectsError = null;
  } catch (err) {
    if (!current()) return;
    state.shell.subjectsError = err;
  }
  paintShell();
  if ((state.tab === 'schemas' && !state.view) || state.view?.kind === 'schema-detail') renderPanel();
}

// "Odśwież": asks every source again and repaints the open tab.
// A moved leadership can be moved again from here on: the next replica
// answer shows where it went.
async function refreshAll() {
  state.justMoved = new Set();
  restartStats();
  refreshReplicas();
  loadSubjects();
  // Only the tab on screen is asked again: reading the journal is audited, and a hidden tab reads nothing.
  if (!state.view && state.tab === 'stats') state.statsView?.refresh();
  if (!state.view && state.tab === 'journal') state.journalView?.refresh();
  state.bridges.denied = false;
  await Promise.all([loadTopics(), loadGroups(), loadBridges()]);
  if (state.view?.kind === 'bridge-detail') loadBridgeDetail({ force: true });
  if (state.view?.kind === 'topic-detail') {
    loadTopicDetail(state.view.name);
    loadProtection();
    if (state.detail?.access?.canAdmin) loadTopicAccess(state.view.name);
  } else if (state.view?.kind === 'consumer-detail') {
    state.consumerMoved = new Set();
    consumerDlqDue = true;
    loadConsumer(consumerKey(state.view.group, state.view.topic));
  } else if (state.view?.kind === 'schema-detail') loadSchemaPage(state.view.subject);
  // Every unprocessed list is asked again, the open one first.
  state.unprocessed.asked = new Map();
  ensureUnprocessed();
  renderPanel();
}

// What Przegląd and Wzory wiadomości read, and where their buttons lead.
// The snapshot as Przegląd reads it: a bridge's consumers by the bridge and route they carry, never by their raw `br-` name,
// and the groups of deleted routes left out (the server sweeps them; they are no lagging consumer).
function overviewStats() {
  return labelledStats({ dropOrphans: true });
}

// The stats snapshot with its bridge consumers named by bridge and route (never by their raw `k:<uid>.br-<id>` group name).
function labelledStats({ dropOrphans = false } = {}) {
  const stats = state.stats;
  if (!stats?.groups) return stats;
  return { ...stats, groups: Bridge.groupsWithBridgeLabels(stats.groups, bridgesWithRoutes(), { dropOrphans }) };
}

const tabContext = {
  view() {
    const sh = state.shell;
    return {
      stats: overviewStats(),
      error: sh.statsError,
      errorKind: sh.statsError ? loadErrorKind(sh.statsError) : null,
      topicList: state.topics,
      nodes: sh.nodes,
      replicaTopics: sh.replicaTopics,
      replicasUnread: sh.replicasUnread,
      replication: sh.replication,
      replicaLags: sh.replicaLags,
      lagSeries: sh.lagSeries,
      instanceLabel: state.instanceLabel,
      stale: Boolean(state.stats && sh.statsError),
      ratePoints: sh.ratePoints,
      nodesMissing: sh.statsMissing.map((n) => statsNodeName(n.nodeId, n.nodeLabel)).filter(Boolean),
      bridges: state.bridges.denied ? null : state.bridges.list,
      nowMs: Date.now(),
    };
  },
  go(action) {
    if (action.kind === 'bridge') { setTab('bridges'); openBridge(action.name); }
    else if (action.kind === 'tab' && TABS.includes(action.tab)) setTab(action.tab);
    else if (action.kind === 'topic') { setTab('topics'); openTopicDetail(action.topic, action.section || DEFAULT_SECTION); }
    else if (action.kind === 'group') openConsumer(action.group, action.topic);
    else if (action.kind === 'dlq') {
      // A topic's unprocessed messages are dealt with in its own section.
      if (action.topic) { setTab('topics'); openTopicDetail(action.topic, 'dlq'); } else setTab('dlq');
    }
    else if (action.kind === 'retry') refreshAll();
  },
};

// What the Statystyki tab cannot read from its own answers.
const statsNames = {
  get other() { return T('stats.other'); },
  topic(name) {
    const topic = topicByName(name);
    if (!topic) return '';
    const partitions = Number(topic.partitions) || 0;
    return [contentTypeLabel(topic.contentType), partitions ? T('stats.partitions', { count: fmtCount(partitions), n: partitions }) : ''].filter(Boolean).join(' · ');
  },
  consumer(group, topic) {
    const held = (state.groups || []).find((g) => g.group === group && g.topic === topic) || { group, topic };
    return consumerLabel(Bridge.groupsWithBridgeLabels([held], bridgesWithRoutes())[0]);
  },
  trigger: (code) => (code ? T(`stats.trigger.${code}`) : ''),
  direction: (kind) => T(`stats.direction.${kind}`),
};

// A node running without a mesh has no id of its own: it is the one the console talks to.
// `label` = what an answer calls the node; the list of nodes knows the others.
function statsNodeName(nodeId, label = '') {
  if (!nodeId) return label || T('stats.this_node');
  rememberNodes(state.shell.nodes);
  return nodeLabel({ nodeId, label: label || (state.shell.nodes || []).find((n) => n.nodeId === nodeId)?.label });
}

const statsContext = {
  names: statsNames,
  nodeName: statsNodeName,
  span: fmtDuration,
  describeError: (err) => describeBusError(err),
  alarmText: (alarm) => T(`stats.alarm.${alarm.code}`),
  query: async (scope, fromMs, toMs) => withoutInternal((await busCall('busStatsQueryRequest', { instanceId: requireInstanceId(state.instanceId), scope, fromMs, toMs })).answer),
  setLive: (live) => state.statsStream?.setLive(live),
  view: () => ({
    names: statsNames,
    knownNodes: (shellNodes() || []).map((n) => ({ nodeId: n.nodeId, label: n.label || '' })),
    canSeeSettings: canAdmin(),
    stale: Boolean(state.shell.liveError),
    outdated: Boolean(state.shell.liveError) && loadErrorKind(state.shell.liveError) === 'outdated',
  }),
  openCsv: ({ answer, filters }) => openStatsExport({
    answer,
    filters,
    instanceLabel: state.instanceLabel,
    names: statsNames,
    nodeName: statsNodeName,
    queryAll: (fromMs, toMs) => statsContext.query({ series: false, nodes: filters.node ? [filters.node] : [], groupByNode: filters.split }, fromMs, toMs),
    describeError: describeBusError,
  }),
  openSettings: () => {
    const instanceId = requireInstanceId(state.instanceId);
    openStatsSettings({
      instanceId,
      api: (kind, payload) => busCall(kind, payload),
      nodeName: statsNodeName,
      describeError: describeBusError,
      alarmText: (alarm) => T(`stats.alarm.${alarm.code}`),
      openScript: (bridgeId) => openStatsScript(instanceId, bridgeId),
      onSaved: () => { if (state.instanceId === instanceId) state.statsView?.refresh(); },
    });
  },
};

// The script for a database administrator who creates the statistics tables: for the role the chosen journal bridge logs in as.
async function openStatsScript(instanceId, bridgeId) {
  try {
    const detail = await bridgeCall.get(bridgeId);
    const { schema, table, username } = Bridge.connectionDraftFromConfig(detail.config);
    openScriptWindow({ call: busCall, instanceId, schema, table, role: username, kind: 'stats', describeError: describeBridgeError });
  } catch (err) {
    toast(describeBridgeError(err), 'error');
  }
}

function setTab(id) {
  if (state.view?.kind === 'topic-detail') closeTopicDetail();
  else if (state.view?.kind === 'consumer-detail') closeConsumer();
  else if (state.view?.kind === 'schema-detail') closeSchema();
  else if (state.view?.kind === 'bridge-detail') closeBridge();
  if (id !== 'bridges') state.bridges.notice = null;
  if (id !== 'topics') state.topicsNotice = null;
  if (id !== 'schemas') state.schemasNotice = null;
  if (id !== 'replication') { state.replicationNotice = null; state.justMoved = new Set(); }
  if (id !== 'dlq') { state.unprocessed.notice = null; state.unprocessed.shown = LIST_STEP; }
  state.tab = id;
  renderPanel();
  if (id === 'replication') refreshLeaderReturn(state.instanceId).then(() => { if (state.tab === 'replication' && !state.view) renderPanel(); });
  // The list is asked again on every entry: a consumer that was swept since (a deleted route's group) must not stay on screen.
  if (id === 'groups') { loadGroups(); ensureBridgeDetails(); }
  if (id === 'dlq') { ensureBridgeDetails(); ensureUnprocessed(); }
}

// Persistent per-view container inside `#tb-panel`, keyed by `VIEW_SLOTS`
// entry (`data-tb-view-slot`, distinct from `ensureSkeleton`'s own
// `data-tb-view` marker on the SAME element - one records "which view is this
// container for" and never changes once created, the other records "which
// skeleton variant is currently built inside it"). Built once, on first
// visit; never removed for the life of the mount.
function ensureViewContainer(panel, key) {
  let el = panel.querySelector(`:scope > [data-tb-view-slot="${key}"]`);
  if (!el) {
    el = document.createElement('div');
    el.dataset.tbViewSlot = key;
    el.hidden = true;
    panel.appendChild(el);
  }
  return el;
}

function renderPanel() {
  const panel = byId('tb-panel');
  if (!panel) return;
  let activeKey = state.tab;
  if (state.view?.kind === 'topic-detail') activeKey = 'detail';
  else if (state.view?.kind === 'consumer-detail') activeKey = 'consumer';
  else if (state.view?.kind === 'schema-detail') activeKey = 'schema';
  else if (state.view?.kind === 'bridge-detail') activeKey = 'bridge';
  let activeEl = null;
  for (const key of VIEW_SLOTS) {
    const el = ensureViewContainer(panel, key);
    el.hidden = key !== activeKey;
    if (key === activeKey) activeEl = el;
  }
  paintFrame();
  if (activeKey !== 'stats') state.statsView?.deactivate();
  if (activeKey !== 'journal') state.journalView?.deactivate();
  if (!activeEl) return;
  if (activeKey === 'overview') { drawOverview(activeEl, tabContext); return; }
  if (activeKey === 'stats') { (state.statsView ??= createStatsView(statsContext)).draw(activeEl); return; }
  if (activeKey === 'schemas') { drawSchemas(activeEl, schemasContext); return; }
  if (activeKey === 'schema') { drawSchemaDetail(activeEl, schemaContext); return; }
  if (activeKey === 'detail') { drawTopicDetail(activeEl, detailContext); runPendingPreview(); return; }
  if (activeKey === 'topics') { drawTopics(activeEl, topicsContext); return; }
  if (activeKey === 'groups') { drawConsumers(activeEl, consumersContext); return; }
  if (activeKey === 'consumer') { drawConsumerDetail(activeEl, consumerContext); return; }
  if (activeKey === 'dlq') { drawUnprocessed(activeEl, unprocessedContext); return; }
  if (activeKey === 'replication') { drawReplication(activeEl, replicationContext); return; }
  if (activeKey === 'bridges') { drawBridges(activeEl, bridgesContext); return; }
  if (activeKey === 'bridge') { drawBridgeDetail(activeEl, bridgeContext); return; }
  if (activeKey === 'journal') { (state.journalView ??= createJournalView(journalContext)).draw(activeEl); return; }
}

// Rebuilds `panel`'s skeleton only when switching CONTEXT within a view
// (preserves focus/scroll/typed-but-not-yet-debounced input across data
// refreshes that call back into the same view's paint function).
function ensureSkeleton(panel, viewId, buildFn) {
  if (panel.dataset.tbView === viewId) return false;
  panel.innerHTML = buildFn();
  panel.dataset.tbView = viewId;
  return true;
}

// =============================================================================
// Live data - the statistics stream (the header, the tab counters, Przegląd,
// the lists, the open pages and Statystyki all read its events) and the slower
// reads of replicas, the open consumer and the bridges, each chained so a slow
// node never overlaps two of them. Started once in mount(), stopped in
// unmount(). A failed stream keeps the last data on screen and turns the header
// to "Brak połączenia" with the age of that data (T12) - it never blanks the
// numbers.
// =============================================================================

function startLiveData() {
  stopLiveData();
  state.statsStream = createStatsStream({
    instanceId: requireInstanceId(state.instanceId),
    subscribe: (kind, payload, handlers) => ApiBinary.subscribe(kind, payload, handlers),
    onOverview: onStatsOverview,
    onLive: onStatsLive,
    onError: onStatsError,
  });
  state.statsStream.restart();
  refreshReplicas();
  // Chained, not an interval: one cycle asks once per topic, and a slow
  // node must not have the next cycle start before the last one answered.
  const poll = { timer: null };
  state.shell.replicaPoll = poll;
  const next = () => {
    poll.timer = setTimeout(async () => {
      try {
        await refreshReplicas();
      } finally {
        if (state.shell.replicaPoll === poll) next();
      }
    }, REPLICA_POLL_MS);
  };
  next();
  // The consumer page (reading places, SLA tiles) has its own, faster cycle;
  // chained so a slow node never overlaps two reloads.
  const consumerPoll = { timer: null };
  state.shell.consumerPoll = consumerPoll;
  const nextConsumer = () => {
    consumerPoll.timer = setTimeout(async () => {
      try {
        if (state.view?.kind === 'consumer-detail') await loadConsumer(consumerKey(state.view.group, state.view.topic));
      } finally {
        if (state.shell.consumerPoll === consumerPoll) nextConsumer();
      }
    }, CONSUMER_POLL_MS);
  };
  nextConsumer();
  // The bridges (list and the open page) are read less often and not at all
  // for a reader who may not manage them.
  const bridgePoll = { timer: null };
  state.shell.bridgePoll = bridgePoll;
  const nextBridge = () => {
    clearTimeout(bridgePoll.timer);
    const fast = [...state.bridges.starting.values()].some((at) => Bridge.startingOpen(at));
    bridgePoll.timer = setTimeout(async () => {
      try {
        if (!state.bridges.denied) {
          await loadBridges();
          if (state.view?.kind === 'bridge-detail') await loadBridgeDetail();
        }
      } finally {
        if (state.shell.bridgePoll === bridgePoll) nextBridge();
      }
    }, fast ? Bridge.STARTING_FAST_POLL_MS : BRIDGE_POLL_MS);
  };
  bridgePoll.next = nextBridge;
  nextBridge();
}

const journalContext = {
  instanceId: () => requireInstanceId(state.instanceId),
  call: (kind, payload) => busCall(kind, payload),
  topics: () => userTopics(state.topics).map((t) => t.name).sort(),
  nodeName: statsNodeName,
  listNodeName: (nodeId, label = '') => {
    if (!nodeId) return statsNodeName(nodeId, label);
    rememberNodes(state.shell.nodes);
    return nodeNameOnly({ nodeId, label }) || T('journal.node_unnamed');
  },
  describeError: (err) => describeBridgeError(err),
  canManageBridges: () => !state.bridges.denied && canAdmin(),
  openBridges: () => pickTab({ kind: 'tab', tab: 'bridges' }),
};

// A start has just been asked for: read the status every second for a while instead of every few seconds.
function pollBridgesFast() {
  state.shell.bridgePoll?.next?.();
}

function stopLiveData() {
  // The stream stops first: leaving the tab afterwards must not open a subscription just to close it.
  state.statsStream?.stop();
  state.statsView?.deactivate();
  state.journalView?.deactivate();
  state.statsView = null;
  state.journalView = null;
  state.statsStream = null;
  if (state.shell.bridgePoll) clearTimeout(state.shell.bridgePoll.timer);
  state.shell.bridgePoll = null;
  if (state.shell.replicaPoll) clearTimeout(state.shell.replicaPoll.timer);
  state.shell.replicaPoll = null;
  if (state.shell.consumerPoll) clearTimeout(state.shell.consumerPoll.timer);
  state.shell.consumerPoll = null;
}

/** Asks for the figures again; resolves once the new stream has answered (or failed). */
function restartStats() {
  return state.statsStream?.restart() ?? Promise.resolve();
}

function onStatsError(err) {
  // The parts that fell silent go stale and the other one stays fresh; a broken stream, both.
  const parts = err?.parts || ['overview', 'live'];
  if (parts.includes('overview')) state.shell.statsError = err;
  if (parts.includes('live')) state.shell.liveError = err;
  paintShell();
  if (state.tab === 'overview' && !state.view) renderPanel();
  // Statistics stay on what they last showed, marked stale now, not at the next answer.
  if (state.tab === 'stats' && !state.view) state.statsView?.repaint();
}

function onStatsLive(event) {
  state.shell.liveError = null;
  state.statsView?.onEvent(event);
}

/** A new overview: one sample of the rate chart per overview the server made. */
function onStatsOverview(event) {
  state.stats = event.snapshot;
  state.shell.statsAt = Date.now();
  state.shell.statsError = null;
  state.shell.statsMissing = event.nodesMissing || [];
  ensureUnprocessed();
  const rate = userRate(state.stats);
  pushRateSample(state.shell.ratePoints, state.shell.statsAt, rate);
  paintShell();
  if (state.tab === 'overview' && !state.view) {
    const body = document.querySelector('#tb-panel > [data-tb-view-slot="overview"]');
    pushOverviewSample(body, rate, state.shell.statsAt);
    renderPanel();
  }
  if ((state.tab === 'topics' || state.tab === 'dlq') && !state.view) renderPanel();
  if (state.tab === 'groups' && !state.view) {
    // A consumer that connected since the list answered shows up in the
    // snapshot first: the list is asked again so its row can be drawn.
    const known = new Set((state.groups || []).map((g) => consumerKey(g.group, g.topic)));
    if (state.groups && (state.stats.groups || []).some((g) => !known.has(consumerKey(g.group, g.topic)))) loadGroups();
    renderPanel();
  }
  if (state.view) renderPanel();
}

// Keeps the live-chart window as epoch-ms points, so a chart built later
// (Przegląd opened after another tab) starts from what the screen already saw.
function pushRateSample(points, atMs, rate) {
  points.push({ x: atMs, y: Number(rate) || 0 });
  const floor = atMs - (CHART_WINDOW_SECS + STREAM_INTERVAL_MS / 1000) * 1000;
  while (points.length && points[0].x < floor) points.shift();
}

// Node state for the header and Przegląd, and which replicas trail their
// leader. The whole-instance answer names the nodes; the per-topic answers
// give the partitions of the reader's topics (the wire partition carries no
// topic name, and the node summary also counts the broker's own `__*`
// topics), from which Przegląd counts leaders, copies and lagging replicas.
// The last few lag samples of every consumer the overview flags as falling
// behind - whether its backlog still grows ("rośnie od") or only waits
// ("czeka od") is read from what the node measured, not guessed.
async function refreshLagSeries(instanceId) {
  const now = Date.now();
  const flagged = (state.stats?.groups || []).filter((g) => isLagging(g, now));
  const next = new Map();
  await Promise.all(flagged.map((g) => busCall('busLagHistoryRequest', {
    instanceId: requireInstanceId(instanceId), group: g.group, topic: g.topic, sinceMs: now - 10 * 60_000,
  }).then((r) => {
    const series = (r?.groups || []).find((x) => x.group === g.group && x.topic === g.topic);
    if (series) next.set(lagSeriesKey(g.group, g.topic), series.samples || []);
  }, () => {})));
  if (state.instanceId === instanceId) state.shell.lagSeries = next;
}

// The per-instance switch lives in the settings list (`bus.leader_return:<instance>`); a failed read keeps what the screen knew.
async function refreshLeaderReturn(instanceId) {
  if (state.leaderReturnPending) return;
  try {
    const { entries } = await ApiBinary.one('settingsListRequest');
    if (state.instanceId === instanceId && !state.leaderReturnPending) state.shell.leaderReturn = leaderReturnEnabled(entries || [], instanceId);
  } catch {
    // The switch stays as it was (or unknown): the card shows it disabled rather than guess.
  }
}

// A read from another node (a leader's own replica list, another node's leadership changes) must not hold the 10 s cycle for long.
const REMOTE_READ_MS = 8000;

// An administrator can change the node's environment while the panel is open, so it is read with every read of the topics.
// A failed read keeps the last answer.
async function syncNodeEnvironment() {
  const now = await nodeEnvironment();
  if (now) state.nodeEnvironment = now;
}

// The topic list moves with the other nodes' work (a topic created there appears here), so every replica cycle reads it again.
// A failed read keeps the list the screen has, and says so: the copies of a topic missing from that list are not known.
// `changed` covers which of its topics this node serves too, so the node's environment is taken only together with the
// list: one taken beside a list that failed would no longer count as a change once the list is read.
async function syncTopicList(instanceId, turn) {
  let fresh;
  let environment;
  try {
    const [list, now] = await Promise.all([busCall('busTopicListRequest', { instanceId: requireInstanceId(instanceId) }), nodeEnvironment()]);
    fresh = userTopics(list.topics);
    environment = now;
  } catch {
    return { changed: false, failed: true };
  }
  if (!turn.writes()) return { changed: false, failed: false };
  environment ||= state.nodeEnvironment;
  const signature = (node, list) => JSON.stringify([node, ...list.map((t) => [t.name, t.partitions, t.environment])]);
  const changed = Boolean(state.topicsError) || signature(environment, fresh) !== signature(state.nodeEnvironment, state.topics);
  state.nodeEnvironment = environment;
  state.topics = fresh;
  state.topicsError = null;
  return { changed, failed: false };
}

// The reads of the copies overlap: "Odśwież" or a finished move asks while the cycle still waits for another node.
// What a later one wrote, a failure included, an earlier one does not write over.
function replicaTurn(instanceId) {
  state.replicaTurns += 1;
  const own = state.replicaTurns;
  return {
    writes() {
      if (state.instanceId !== instanceId || state.shell.replicaTurn > own) return false;
      state.shell.replicaTurn = own;
      return true;
    },
  };
}

async function refreshReplicas() {
  const instanceId = state.instanceId;
  if (!instanceId || !state.topicsLoaded) return;
  const turn = replicaTurn(instanceId);
  let all;
  try {
    all = await busCall('busReplicaListRequest', buildReplicaListRequest(instanceId, ''));
  } catch {
    // The last copies stay on the screen, but neither the header nor the page under it vouches for them any more.
    if (!turn.writes()) return;
    state.shell.replicasUnread = true;
    state.shell.replicaTopics = state.shell.replicaTopics?.map((t) => ({ ...t, unread: true })) ?? null;
    paintShell();
    if (state.view?.kind === 'topic-detail' || (!state.view && (state.tab === 'overview' || state.tab === 'replication'))) renderPanel();
    return;
  }
  const { changed: topicsChanged, failed: topicsUnread } = await syncTopicList(instanceId, turn);
  if (state.instanceId !== instanceId) return;
  const names = state.topics.map((t) => t.name);
  const listed = all?.nodes || [];
  const localId = listed.find((n) => n.isLocal)?.nodeId || null;
  // A topic's `__dlq.` partitions move with it and weigh into what a node leads, so they are read too, but
  // only where the leadership card is shown (two nodes); a topic without unprocessed messages has none.
  const withDlq = listed.length >= 2;
  const partitionsOf = (topic) => busCall('busReplicaListRequest', buildReplicaListRequest(instanceId, topic)).then(
    (r) => ({ partitions: r?.partitions || [], unread: false }),
    (err) => ({ partitions: [], unread: loadErrorKind(err) !== 'denied' }),
  );
  const perTopic = await Promise.all(names.map(async (topic) => ({
    topic,
    ...await partitionsOf(topic),
    dlqPartitions: withDlq ? (await partitionsOf(`__dlq.${topic}`)).partitions : [],
  })));
  if (!turn.writes()) return;
  // A node that stopped a moment ago is still "reachable" for the mesh; the partitions and heartbeats say otherwise.
  const nodes = markSilent(listed, perTopic);
  const since = state.shell.reachableSince;
  const known = new Map((state.shell.nodes || []).map((n) => [n.nodeId, n.reachable !== false]));
  for (const n of nodes) {
    if (n.reachable === false) since.delete(n.nodeId);
    else if (known.get(n.nodeId) === false && !since.has(n.nodeId)) since.set(n.nodeId, Date.now());
  }
  // A node's own view of a partition it does not lead trails the leader's (its in-sync set above all): the
  // leaders' answers decide the copies and the moves of those partitions. Until a leader has answered, its
  // partitions are marked and the moves wait on "sprawdzam" instead of a verdict from this node's view.
  const keyed = (topic, partitions, dlq) => ({ key: dlq ? `__dlq.${topic}` : topic, partitions });
  const lists = perTopic.flatMap((t) => [keyed(t.topic, t.partitions, false), keyed(t.topic, t.dlqPartitions, true)]);
  const overlaid = (answers) => perTopic.map((t) => ({
    ...t,
    partitions: overlayLeaderRows(t.partitions, answers.get(t.topic), localId, nodes),
    dlqPartitions: overlayLeaderRows(t.dlqPartitions, answers.get(`__dlq.${t.topic}`), localId, nodes),
  }));
  const publish = (view) => {
    rememberNodes(nodes);
    state.shell.nodes = nodes;
    state.shell.replication = all?.replication || null;
    state.shell.replicaTopics = view;
    state.shell.replicasUnread = topicsUnread || view.some((t) => t.unread);
    state.shell.replicaLags = laggingReplicas(view, nodes);
  };
  const repaint = (full) => {
    paintShell();
    rebalanceHandle?.refresh();
    if (state.view?.kind === 'topic-detail') {
      // The page's partition numbers and sizes move with the log; they come
      // with the topic's own answer, asked again on the replica cadence.
      if (full) loadTopicDetail(state.view.name);
      return;
    }
    if (state.view?.kind === 'consumer-detail') return;
    if (!state.view && (state.tab === 'overview' || state.tab === 'replication' || state.tab === 'groups' || (topicsChanged && state.tab === 'topics'))) renderPanel();
  };
  const previous = state.shell.leaderAnswers;
  const firstView = overlaid(previous);
  const waiting = firstView.some((t) => [...t.partitions, ...t.dlqPartitions].some((p) => p.awaitsLeader));
  if (waiting) {
    publish(firstView);
    repaint(false);
  }
  // Other nodes are only asked while a screen that shows what they say is open: Przegląd and "Kopie i nody"
  // (copies, leaders), a topic's "Partycje i kopie" (the moves); the leadership history is only on "Kopie i nody".
  const onTab = (tab) => !state.view && state.tab === tab;
  const watching = onTab('overview') || onTab('replication') || state.view?.kind === 'topic-detail';
  const [answers, history] = await Promise.all([
    !watching ? previous : askLeaders({
      lists,
      localId,
      nodes,
      read: (key, leaderId) => busCall('busReplicaListRequest', buildReplicaListRequest(instanceId, key), { targetNodeId: leaderId, timeoutMs: REMOTE_READ_MS }),
    }),
    // The audit log is kept per node: a move started from another node is in that node's history only.
    !onTab('replication') ? { failovers: state.shell.failovers, incomplete: state.shell.failoversIncomplete } : collectFailovers({
      own: all?.failovers || [],
      previous: state.shell.failovers,
      nodes,
      read: (nodeId) => busCall('busReplicaListRequest', buildReplicaListRequest(instanceId, ''), { targetNodeId: nodeId, timeoutMs: REMOTE_READ_MS }),
    }),
  ]);
  if (!turn.writes()) return;
  state.shell.leaderAnswers = answers;
  publish(overlaid(answers));
  state.shell.failovers = history.failovers;
  state.shell.failoversIncomplete = history.incomplete;
  if (state.tab === 'replication' && !state.view) await refreshLeaderReturn(instanceId);
  await refreshLagSeries(instanceId);
  if (state.instanceId !== instanceId) return;
  repaint(true);
}

function sprite(id) {
  return `<svg class="icon"><use href="#i-${id}"/></svg>`;
}

// =============================================================================
// Topiki (T02): the list lives in modules/tentabus/topics.js, the creator,
// the delete window and the message preview in their own modules; the
// shell loads the data and says where each move leads.
// =============================================================================

async function loadTopics() {
  const instanceId = state.instanceId;
  try {
    // The broker's own `__*` topics (unprocessed-message stores, metrics) are
    // never shown as topics: every list, count and picker reads this one.
    const [list] = await Promise.all([busCall('busTopicListRequest', { instanceId: requireInstanceId(instanceId) }), syncNodeEnvironment()]);
    if (state.instanceId !== instanceId) return;
    state.topics = userTopics(list.topics);
    state.topicsError = null;
  } catch (err) {
    if (state.instanceId !== instanceId) return;
    // The last list stays for the other tabs; Topiki shows the failure itself.
    state.topicsError = err;
  }
  state.topicsLoaded = true;
  if (state.tab === 'topics' && !state.view) renderPanel();
  paintShell();
  refreshReplicas();
  if (state.tab === 'overview' && !state.view) renderPanel();
}

const topicsContext = {
  view() {
    return {
      topics: state.topicsLoaded && !state.topicsError ? state.topics : null,
      error: state.topicsError,
      errorKind: state.topicsError ? loadErrorKind(state.topicsError) : null,
      stats: state.stats,
      nodeEnvironment: state.nodeEnvironment,
      instanceLabel: state.instanceLabel,
      canAdmin: canAdmin(),
      notice: state.topicsNotice,
      nowMs: Date.now(),
    };
  },
  go(action) {
    if (action.kind === 'open') openTopicDetail(action.topic);
    else if (action.kind === 'preview') openTopicPreview(action.topic);
    else if (action.kind === 'delete') openTopicDeleteWindow(action.topic);
    else if (action.kind === 'create') openCreator();
    else if (action.kind === 'retry') { state.topicsError = null; state.topicsLoaded = false; renderPanel(); loadTopics(); }
  },
};

const describeBusDetail = (err) => busRefusalDetail(err?.message);
const describeBusError = (err) => protectionRefusal(err?.message, state.managesProtection) || Bridge.bridgeErrorText(err?.message, hintNodeName) || schemaKindMismatchText(err?.message) || busRefusalText(err?.message) || mapBusErrorMessage(err?.message, T, hintNodeName);

function topicByName(name) {
  return state.topics.find((t) => t.name === name) || null;
}

// Where a new topic would be led: the reachable node that the fewest partitions prefer, from the last poll.
// `{ node, partitions, older }` - `older` when a node cannot take part in an automatic choice yet.
function leaderHint() {
  const nodes = state.shell.nodes || [];
  if (nodes.length < 2 || !state.shell.replicaTopics) return null;
  const least = leastLoadedNode({ perTopic: state.shell.replicaTopics, nodes });
  return { node: least ? least.label : null, tied: least?.tied || null, partitions: least ? least.partitions : 0, older: nodes.some(isOlderNode) };
}

function openCreator() {
  if (!canAdmin()) return;
  const instanceId = state.instanceId;
  openTopicCreator({
    instanceId: requireInstanceId(instanceId),
    instanceLabel: state.instanceLabel,
    capabilities: state.capabilities,
    subjects: state.shell.subjectsError ? null : state.shell.subjects,
    reloadSubjects: async () => {
      await loadSubjects();
      if (state.shell.subjectsError) throw state.shell.subjectsError;
      return state.shell.subjects || [];
    },
    existingNames: state.topics.map((t) => t.name),
    leaderHint: leaderHint(),
    create: (request) => busCall('busTopicCreateRequest', request),
    describeError: describeBusError,
    onCreated: async ({ name, schemaId, plan }) => {
      if (state.instanceId !== instanceId) return;
      const text = schemaId
        ? T('topics.created_text_schema', { name: schemaId })
        : T(`topics.created_text_${plan.kind === 'single' ? 'single' : 'plain'}`);
      state.topicsNotice = { tone: 'success', title: T('topics.created_title', { name }), text };
      await loadTopics();
      restartStats();
    },
  });
}

// The schema a record of a binary topic was encoded under (`schemaRefId` of the record), for the topic or its `__dlq.` topic: the
// sub-schema of the reader's own rule when it has one.
// Whether the topic is checked with an Avro, Protobuf or Thrift pattern, as far as the loaded pattern list says.
function topicIsBinary(name) {
  const schemaId = (topicByName(name) || state.detail?.topic)?.schemaId;
  return Boolean(schemaId) && schemaKind((state.shell.subjects || []).find((s) => s.subject === schemaId)?.schemaType) === 'binary';
}

function recordSchemaLoader(instanceId) {
  return async (topic, schemaRefId) => (await busCall('busSchemaForRecordGetRequest', { instanceId, topic, schemaRefId })).schema;
}

function openTopicPreview(name, initial = null) {
  const instanceId = state.instanceId;
  const topic = topicByName(name);
  openMessagePreview({
    loadRecordSchema: recordSchemaLoader(requireInstanceId(instanceId)),
    binaryTopic: topicIsBinary(name),
    initial,
    instanceId: requireInstanceId(instanceId),
    topic: name,
    partitionCount: topic?.partitions ?? state.detail?.topic?.partitions ?? 1,
    browse: async (request) => (await busCall('busMessagesBrowseRequest', request)).result,
    loadPartitions: async () => (await busCall('busTopicDetailRequest', { instanceId, name }))?.partitions || [],
    describeError: describeBusError,
  });
}

let topicDeleteOpening = false;
async function openTopicDeleteWindow(name) {
  if (!canAdmin() || topicDeleteOpening) return;
  topicDeleteOpening = true;
  try { await openTopicDeleteWindowNow(name); } finally { topicDeleteOpening = false; }
}

async function openTopicDeleteWindowNow(name) {
  const instanceId = state.instanceId;
  // A topic with a bridge route is refused before anything is typed; a bridge whose config is not loaded yet is read first.
  await ensureBridgeDetails();
  if (state.instanceId !== instanceId) return;
  const users = Bridge.bridgesUsingTopic(state.bridges.list, state.bridgeDetails, name);
  if (users.length) { openTopicDeleteBlocked({ topic: name, users }); return; }
  const topic = topicByName(name) || state.detail?.topic || { name, partitions: 0 };
  const consumers = (state.stats?.groups || []).filter((g) => g.topic === name && !isInternalGroupId(g.group)).map((g) => g.group);
  openTopicDelete({
    topic,
    stats: findTopicStats(state.stats?.topics, name),
    consumers,
    loadCounts: async () => {
      const [acl, policies] = await Promise.allSettled([
        busCall('busAclListRequest', { instanceId, topic: name }),
        busCall('busFieldPolicyListRequest', { instanceId, topic: name }),
      ]);
      return {
        aclCount: acl.status === 'fulfilled' ? (acl.value?.entries || []).length : null,
        policyCount: policies.status === 'fulfilled' ? (policies.value?.policies || []).length : null,
      };
    },
    remove: async () => {
      try {
        await busCall('busTopicDeleteRequest', { instanceId: requireInstanceId(instanceId), name, generation: topic.generation });
      } catch (err) {
        // Another topic has the name by now: the next window is to be opened on that one.
        if (busErrorCode(err?.message) === 'topic_created_again' && state.instanceId === instanceId) loadTopics();
        throw err;
      }
    },
    describeError: describeBusError,
    onDeleted: async () => {
      if (state.instanceId !== instanceId) return;
      state.topicsNotice = { tone: 'success', title: T('topics.deleted_title', { name }), text: T('topics.deleted_text') };
      if (state.view?.name === name) closeTopicDetail();
      state.tab = 'topics';
      renderPanel();
      await loadTopics();
      restartStats();
    },
  });
}

// =============================================================================
// A topic's page (Topiki › <topic>): its sections, the settings windows and
// moving a partition's leadership. The page itself is modules/tentabus/
// topic-detail.js; the shell loads the topic and says where each move leads.
// =============================================================================

function openTopicDetail(name, section = DEFAULT_SECTION) {
  if (state.view?.kind === 'schema-detail') closeSchema();
  if (state.view?.name !== name) {
    state.detail = null;
    state.detailError = null;
    state.detailNotice = null;
    state.access = freshAccess(name);
    accessTurn += 1;
    state.hiding = freshHiding(name);
    hidingTurn += 1;
    state.topicJournal = freshTopicJournal(name);
    state.justMoved = new Set();
    state.unprocessed.sectionShown = LIST_STEP;
  }
  state.view = { kind: 'topic-detail', name, section: TOPIC_SECTIONS.includes(section) ? section : DEFAULT_SECTION };
  renderPanel();
  loadTopicDetail(name);
  loadProtection();
  ensureBridgeDetails();
  ensureUnprocessed();
  if (state.view.section === 'journal') loadTopicJournal(name);
}

function closeTopicDetail() {
  pendingPreview = null;
  state.view = null;
  state.detail = null;
  state.detailError = null;
  state.detailNotice = null;
  state.access = freshAccess();
  accessTurn += 1;
  state.hiding = freshHiding();
  hidingTurn += 1;
  state.topicJournal = freshTopicJournal();
  state.schemaCheck = { topic: null, key: null, problem: null };
  state.justMoved = new Set();
}

// A failed reload keeps the page it already shows (the header says the data
// is old); only a topic never loaded, or one deleted since, shows the failure.
const loadTopicDetail = topicDetailLoader({
  fetch: async (instanceId, name) => (await Promise.all([
    busCall('busTopicDetailRequest', { instanceId: requireInstanceId(instanceId), name }), syncNodeEnvironment(),
  ]))[0],
  context: () => ({ instanceId: state.instanceId, name: state.view?.name }),
  apply({ detail, error }) {
    if (!error) {
      const firstAdmin = detail?.access?.canAdmin === true && state.detail?.access?.canAdmin !== true;
      state.detail = detail;
      state.detailError = null;
      // The counters of Dostęp and Ukrywanie danych need their entries, whatever section is open.
      if (firstAdmin && state.access.acl == null) loadTopicAccess(state.view.name);
      loadSchemaProblem(detail?.topic);
      if (detail?.access?.canAdmin === true && (firstAdmin || (state.hiding.schemaSettled && state.hiding.schemaFor !== (detail.topic?.schemaId || '')))) {
        loadTopicHiding(state.view.name);
      }
    } else {
      const missing = busErrorCode(error?.message) === 'topic_not_found';
      // A failed reload keeps the page it had; only "gone" replaces it.
      if (state.detail && !missing) return;
      if (missing) state.detail = null;
      state.detailError = error;
    }
    renderPanel();
  },
});

// Whether the pattern the topic checks with holds a refused character: such a pattern no longer compiles, so
// every write to the topic fails while the traffic figures look fine. Judged here from the pattern's text with
// the dashboard's copy of the list (the server's flag would need a wire field on every pattern row; one read per
// topic and pattern version is cheap) and asked again only when the pattern or its newest version changes.
async function loadSchemaProblem(topic) {
  if (!topic) return;
  const instanceId = state.instanceId;
  const keyOf = (version) => `${instanceId}|${topic.schemaId || ''}|${version ?? ''}|${subjectByName(topic.schemaId)?.deprecatedAtMs ?? ''}`;
  const listed = keyOf(subjectByName(topic.schemaId)?.latestVersion);
  if (state.schemaCheck.topic === topic.name && state.schemaCheck.key === listed) return;
  const sameTopic = state.schemaCheck.topic === topic.name;
  state.schemaCheck = { topic: topic.name, key: sameTopic ? state.schemaCheck.key : null, problem: sameTopic ? state.schemaCheck.problem : null };
  if (!topic.schemaId) return;
  try {
    const got = await busCall('busSchemaGetRequest', { instanceId: requireInstanceId(instanceId), subject: topic.schemaId });
    if (state.instanceId !== instanceId || state.schemaCheck.topic !== topic.name) return;
    // The version read, not the one the list promised, names what was judged; the kind comes from the list as it
    // stands now (the answer carries none).
    const { version, problem } = judgedSchema(topic.schemaId, got, subjectByName(topic.schemaId)?.schemaType);
    state.schemaCheck.key = keyOf(version);
    state.schemaCheck.problem = problem;
    renderPanel();
  } catch {
    // The page needs no more than it had; the next poll asks again only when the pattern changed.
  }
}

let protectionTurn = 0;

// The organization's anonymization rules for this instance. They are kept outside the bus, in its data protection
// settings, so only someone who manages those asks for them; a failure is said as a failure, never as "no rule".
async function loadProtection() {
  if (!state.managesProtection) return;
  const { instanceId } = state;
  const turn = ++protectionTurn;
  let next;
  try {
    const data = await connectData();
    // The session may have moved to another organization, whose rules say nothing about this topic.
    if (data.orgId !== state.capabilities.orgId) throw new Error(I18n.t('governance.session_changed'));
    const { releases, detector } = await data.send('Policy');
    next = { rules: releases.filter((r) => r.destination === 'bus' && r.scope === instanceId), detector, error: '' };
  } catch (err) {
    next = { rules: [], detector: null, error: problem(err) };
  }
  if (turn !== protectionTurn || state.instanceId !== instanceId) return;
  state.protection = next;
  renderPanel();
}

// What the open topic's page says about it; `null` for a reader who may not know.
function topicProtection() {
  const topic = state.detail?.topic;
  if (!state.managesProtection || !topic) return null;
  return {
    state: protectionState(state.protection, topic),
    error: state.protection?.error || '',
    supported: Boolean(protectableFormat(topic)),
  };
}

/** The section the open topic's page shows (a closed one falls back). */
function currentSection() {
  // Until the topic answers (or when it is gone) nothing is known to be
  // closed, so the address keeps the section that was asked for.
  if (!state.detail) return state.view.section;
  return effectiveSection(state.view.section, accessHere(state.detail, state.nodeEnvironment));
}

// Which journal bridges the topic can be recorded in; only its administrators with `bus.bridge` see them.
async function loadTopicJournal(name) {
  const instanceId = state.instanceId;
  const current = () => state.instanceId === instanceId && state.view?.kind === 'topic-detail' && state.view.name === name;
  const next = freshTopicJournal(name);
  try {
    const reply = await busCall('busLogSourcesRequest', { instanceId: requireInstanceId(instanceId), topic: name });
    next.sources = reply.sources || [];
    next.keySinceMs = reply.keySearchSinceMs != null ? Number(reply.keySearchSinceMs) : null;
  } catch (err) {
    if (loadErrorKind(err) === 'denied') next.denied = true;
    else next.error = describeBusError(err);
  }
  if (!current()) return;
  state.topicJournal = next;
  // The routes come from the bridges' stored settings, read through the list.
  if (next.sources?.length) await loadBridges();
  if (current()) await ensureBridgeDetails();
  if (current()) renderPanel();
}

// Writes the card's choice: the route on the chosen bridge first, then it is taken from the others.
async function saveTopicJournal({ set, removals }) {
  const name = state.view?.name;
  const done = [];
  try {
    if (set) {
      const detail = await bridgeCall.get(set.bridgeId);
      await bridgeCall.routeSet(detail, set.route);
      done.push(set.bridgeId);
    }
    for (const { bridgeId, routeId } of removals) {
      const detail = await bridgeCall.get(bridgeId);
      await bridgeCall.routeRemove(detail, routeId);
      done.push(bridgeId);
    }
  } catch (err) {
    state.bridgeDetails.delete(set?.bridgeId);
    for (const id of done) state.bridgeDetails.delete(id);
    loadTopicJournal(name);
    return describeBridgeError(err);
  }
  for (const id of done) state.bridgeDetails.delete(id);
  state.detailNotice = { section: 'journal', tone: 'success', title: T('journal_topic.saved'), text: '' };
  await loadTopicJournal(name);
  return null;
}

function openJournalOfTopic(topic, bridgeId) {
  setTab('journal');
  state.journalView?.show({ topic, bridgeId });
}

// "Dodaj zasadę ukrywania dla tego klucza": the topic's rules, with the add window opened on the key of the journal bridge.
function addRuleForJournalKey(name, bridgeId) {
  const keyUid = state.bridgeDetails.get(bridgeId)?.keyUid;
  const source = state.topicJournal.sources?.find((s) => s.bridgeId === bridgeId);
  state.view.section = 'hiding';
  state.detailNotice = null;
  if (keyUid) {
    pendingPreview = { topic: name, action: { kind: 'hiding-add', subject: { subjectType: 'api_key', subjectId: keyUid, label: source?.name || '', bridgeName: source?.name || '' } } };
  }
  renderPanel();
  loadTopicHiding(name);
}

const detailContext = {
  save: (plan) => saveTopicJournal(plan),
  view() {
    const sh = state.shell;
    return {
      name: state.view.name,
      detail: state.detail,
      error: state.detailError,
      errorKind: state.detailError ? loadErrorKind(state.detailError) : null,
      section: state.view.section,
      stats: labelledStats(),
      subjects: sh.subjectsError ? null : sh.subjects,
      capabilities: state.capabilities,
      nodes: sh.nodes || [],
      replicaTopics: sh.replicaTopics,
      replicasUnread: sh.replicasUnread,
      replication: sh.replication,
      replicaLags: sh.replicaLags,
      lagSeries: sh.lagSeries,
      notice: state.detailNotice,
      justMoved: state.justMoved,
      unprocessed: state.unprocessed.byTopic.get(state.view.name) ?? null,
      unprocessedShown: state.unprocessed.sectionShown,
      groupBridges: bridgesWithRoutes(),
      accessData: state.access.topic === state.view.name ? state.access : null,
      bridges: state.bridges.denied ? null : state.bridges.list,
      bridgeDetails: state.bridgeDetails,
      hidingData: state.hiding.topic === state.view.name ? state.hiding : null,
      nodeEnvironment: state.nodeEnvironment,
      protection: topicProtection(),
      journalData: { ...state.topicJournal, details: state.bridgeDetails, rows: state.bridges.list },
      schemaProblem: state.schemaCheck.topic === state.view.name ? state.schemaCheck.problem : null,
      instanceId: state.instanceId,
      instanceLabel: state.instanceLabel,
      nowMs: Date.now(),
    };
  },
  go(action, button) {
    const name = state.view?.name;
    if (!name) return;
    if (action.kind === 'back') { setTab('topics'); return; }
    if (action.kind === 'schema') { openSchema(action.subject); return; }
    if (action.kind === 'bridge-open') { setTab('bridges'); openBridge(action.name); return; }
    if (action.kind === 'section' || action.kind === 'dlq') {
      const section = action.kind === 'dlq' ? 'dlq' : action.section;
      if (!TOPIC_SECTIONS.includes(section) || section === state.view.section) return;
      state.view.section = section;
      state.detailNotice = null;
      state.unprocessed.sectionShown = LIST_STEP;
      renderPanel();
      ensureUnprocessed();
      if (section === 'journal') loadTopicJournal(name);
      if (section === 'hiding') loadProtection();
    } else if (action.kind === 'protection-reload') {
      state.protection = null;
      renderPanel();
      loadProtection();
    } else if (action.kind === 'protection-open' || action.kind === 'protection-settings') {
      // The rule is edited in one place; the link only names the topic, the reader saves there.
      const rule = action.kind === 'protection-open' ? { bus: state.instanceId, topic: name } : {};
      Router.navigate('data-protection', { tab: 'policy', orgId: state.capabilities.orgId, ...rule });
    } else if (action.kind === 'journal-open') openJournalOfTopic(name, action.bridgeId);
    else if (action.kind === 'journal-add-rule') addRuleForJournalKey(name, action.bridgeId);
    else if (action.kind === 'journal-add-bridge') openBridgeCreator('message_log');
    else if (action.kind === 'unp-view') openUnprocessedWindow('view', name, action.key);
    else if (action.kind === 'unp-retry') openUnprocessedWindow('retry', name, action.key);
    else if (action.kind === 'unp-discard') openUnprocessedWindow('discard', name, action.key);
    else if (action.kind === 'unp-retry-all') openUnprocessedRetryAll(name, 'topic');
    else if (action.kind === 'unp-more') showMoreUnprocessed(name);
    else if (action.kind === 'unp-reload') loadUnprocessedTopic(name);
    else if (action.kind === 'preview') openTopicPreview(name);
    else if (action.kind === 'delete') openTopicDeleteWindow(name);
    else if (action.kind === 'change') openTopicSettings(name, action.card);
    else if (action.kind === 'transfer') openPartitionTransfer(name, action.partition, 'topic');
    else if (action.kind === 'fill-copies') openFillCopiesWindow(name);
    else if (action.kind === 'group') openConsumer(action.group, name);
    else if (action.kind === 'retry') { state.detailError = null; renderPanel(); loadTopicDetail(name); }
    else if (action.kind === 'access-reload') loadTopicAccess(name);
    else if (action.kind === 'hiding-reload') loadTopicHiding(name);
    else if (action.kind.startsWith('access-') || action.kind.startsWith('key-')) {
      openAccessWindow(name, action, button).catch((err) => toast(describeBusError(err), 'error'));
    }
    else if (action.kind.startsWith('hiding-')) openHidingWindow(name, action);
  },
};

function openTopicSettings(name, card) {
  const detail = state.detail;
  if (!detail?.access?.canAdmin) return;
  const instanceId = state.instanceId;
  openSettingsWindow(card, {
    instanceId: requireInstanceId(instanceId),
    view: { ...detailContext.view(), topic: detail.topic, partitions: detail.partitions || [] },
    update: (request) => busCall('busTopicUpdateRequest', request),
    describeError: describeBusError,
    onSaved: async (notice) => {
      if (state.instanceId !== instanceId || state.view?.name !== name) return;
      state.detailNotice = { section: 'settings', tone: 'success', title: notice.title, text: notice.text };
      await loadTopicDetail(name);
      loadTopics();
      if (card === 'write') refreshReplicas();
    },
  });
}

// =============================================================================
// A topic's Dostęp: the entries of people, groups and addons, and the keys of
// outside systems (modules/tentabus/topic-access.js). Loaded for a topic's
// administrator only; the keys' own list and scopes for the server
// administrator only (those requests are site-admin on the server).
// =============================================================================

let accessTurn = 0;

async function fetchKeys() {
  const list = await ApiBinary.list('apiKeyListRequest', { arrayKey: 'keys' });
  const general = (list || []).filter((k) => k.keyType === 'general');
  return Promise.all(general.map(async (k) => ({
    keyId: k.keyId,
    name: k.name,
    lastUsedAtEpoch: k.lastUsedAtEpoch ?? null,
    scopes: (await ApiBinary.action('apiKeyScopeListRequest', { keyUid: k.keyId }))?.entries || [],
  })));
}

// Only the newest answer for the open topic lands: a load asked before a
// change must not paint the entries as they were before it.
async function loadTopicAccess(name) {
  const instanceId = state.instanceId;
  const turn = ++accessTurn;
  const current = () => accessTurn === turn && state.instanceId === instanceId && state.view?.name === name;
  const siteAdmin = state.capabilities?.isSiteAdmin === true;
  const [acl, keys] = await Promise.allSettled([
    busCall('busAclListRequest', { instanceId: requireInstanceId(instanceId), topic: name }),
    siteAdmin ? fetchKeys() : Promise.resolve(null),
  ]);
  if (!current()) return;
  const next = freshAccess(name);
  if (acl.status === 'fulfilled') {
    next.acl = acl.value?.entries || [];
    next.everyTopic = acl.value?.everyTopic || [];
  } else next.aclError = describeBusError(acl.reason);
  if (keys.status === 'fulfilled') next.keys = keys.value;
  else next.keysError = describeBusError(keys.reason);
  // A failed reload keeps what the section showed.
  if (!next.acl && state.access.topic === name && state.access.acl) {
    next.acl = state.access.acl;
    next.everyTopic = state.access.everyTopic;
    next.aclError = null;
  }
  state.access = next;
  renderPanel();
}

// A key-revoke click looks up the flows reading as the key before the window
// opens; a second click while that is in flight must not open a second window.
let revokeLookupBusy = false;

async function openAccessWindow(name, action, button) {
  const detail = state.detail;
  if (!detail?.access?.canAdmin || !state.access.acl) return;
  const instanceId = state.instanceId;
  const where = { instanceId: requireInstanceId(instanceId), orgId: state.capabilities.orgId || '', topic: name };
  const rows = subjectRows(state.access.acl);
  const still = () => state.instanceId === instanceId && state.view?.name === name;
  const onSaved = async (notice) => {
    if (!still()) return;
    state.detailNotice = { section: 'access', tone: 'success', title: notice.title, text: notice.text };
    await loadTopicAccess(name);
    loadTopicDetail(name);
  };
  // Several requests may have gone through before one was refused: the
  // section shows what the server holds either way.
  const reloadAfter = (send) => async (request) => {
    try {
      return await send(request);
    } finally {
      if (still()) loadTopicAccess(name);
    }
  };
  const subjectCtx = {
    instanceId: where.instanceId,
    topic: name,
    rows,
    directory: ({ kind, query }) => busCall('busSubjectDirectoryRequest', { instanceId: where.instanceId, kind, query }),
    setAcl: reloadAfter((request) => busCall('busAclSetRequest', request)),
    describeError: describeBusError,
    onSaved,
  };
  if (action.kind === 'access-grant') { openAccessGrant(subjectCtx); return; }
  if (action.kind === 'access-change' || action.kind === 'access-remove') {
    const row = rows.find((r) => `${r.subjectType}:${r.subjectId}` === action.subject);
    if (!row) return;
    if (action.kind === 'access-change') openAccessChange(row, subjectCtx);
    else openAccessRemove(row, subjectCtx);
    return;
  }
  if (state.capabilities?.isSiteAdmin !== true || !where.orgId) return;
  const keyCtx = {
    where,
    instanceLabel: state.instanceLabel,
    orgName: capabilityOrgName(),
    origin: window.location.origin,
    describeError: describeBusError,
    onSaved,
  };
  if (action.kind === 'key-issue') {
    openKeyIssue({
      ...keyCtx,
      create: (request) => ApiBinary.action('apiKeyCreateRequest', request),
      onIssued: onSaved,
    });
    return;
  }
  const keys = keyRows({ aclEntries: state.access.acl, keys: state.access.keys, instanceId: where.instanceId, orgId: where.orgId, bridges: state.bridges.list });
  if (action.kind === 'key-clear') {
    const gone = keys.find((k) => k.keyId === action.keyId && k.gone);
    if (gone) openGoneKeyClear(gone, { ...keyCtx, aclEntries: state.access.acl, setAcl: subjectCtx.setAcl });
    return;
  }
  const key = keys.find((k) => k.keyId === action.keyId && k.known);
  if (!key) return;
  if (action.kind === 'key-rights') {
    openKeyRights(key, { ...keyCtx, scope: reloadAfter(({ kind, payload }) => ApiBinary.action(kind, payload)) });
  } else if (action.kind === 'key-revoke') {
    if (revokeLookupBusy) return;
    revokeLookupBusy = true;
    const disabledHere = button != null && !button.hasAttribute('disabled');
    if (disabledHere) {
      button.setAttribute('disabled', '');
      button.setAttribute('aria-busy', 'true');
    }
    let serviceFlows = [];
    let serviceFlowsUnknown = false;
    try {
      serviceFlows = await ApiBinary.list('serviceAccountUsageRequest', { payload: { keyUid: key.keyId }, arrayKey: 'flows' });
    } catch (_) {
      serviceFlowsUnknown = true;
    } finally {
      revokeLookupBusy = false;
      if (disabledHere) {
        button.removeAttribute('disabled');
        button.removeAttribute('aria-busy');
      }
    }
    // The user may have left this topic or instance while the lookup ran.
    if (!still()) return;
    openKeyRevoke(key, {
      ...keyCtx,
      serviceFlows,
      serviceFlowsUnknown,
      revoke: reloadAfter((request) => ApiBinary.action('apiKeyRevokeRequest', request)),
    });
  }
}

// =============================================================================
// A topic's Ukrywanie danych: the rules of what each person, group or addon
// sees or may write (modules/tentabus/topic-hiding.js). Loaded for a topic's
// administrator only, with the message pattern the fields are read from.
// =============================================================================

let hidingTurn = 0;

// The pattern a JSON topic checks with, for its field list: the version the
// topic validates against (`SchemaGet` without a version).
// The kind of pattern decides whether rules can work at all (a binary pattern
// refuses them), the content type only which fields they name.
async function fetchFieldSchema(instanceId, topic) {
  if (!topic?.schemaId) return null;
  let row = null;
  try {
    const named = (list) => (list || []).find((s) => s.subject === topic.schemaId) ?? null;
    row = named(state.shell.subjects);
    // A binary pattern is read fresh: whether it was withdrawn since decides if a rule can be made.
    if (!row || schemaKind(row.schemaType) === 'binary') row = named((await busCall('busSchemaSubjectListRequest', { instanceId })).subjects) ?? row;
  } catch {
    // The server still refuses a rule it cannot apply.
  }
  const schemaType = row?.schemaType ?? null;
  if (schemaKind(schemaType) === 'binary') return fetchBinaryFieldSchema(instanceId, topic.schemaId, row);
  // A JSON pattern names the fields; so does an XSD of an XML topic (its root's children, `readXsdFields`).
  const format = topicFormat(topic.contentType);
  if (format !== 'json' && !(format === 'xml' && schemaType === 'xsd')) return null;
  try {
    const got = await busCall('busSchemaGetRequest', { instanceId, subject: topic.schemaId });
    return { subject: topic.schemaId, schemaType, version: got?.schema?.version ?? null, text: got?.schemaText ?? '' };
  } catch {
    return { failed: true };
  }
}

// The top-level fields of an Avro, Protobuf or Thrift pattern, as the server lists them (the names a rule may use), with the
// type of each read from the text when it can be: the text only labels, it never decides which names exist.
async function fetchBinaryFieldSchema(instanceId, subject, row) {
  const named = { subject, schemaType: row.schemaType };
  if (row.deprecatedAtMs != null) return { ...named, withdrawn: true };
  if (!state.capabilities?.binaryFieldActions?.includes('hide')) return named;
  try {
    const got = await busCall('busSchemaFieldsGetRequest', { instanceId, subject });
    let types = [];
    try {
      const text = (await busCall('busSchemaGetRequest', { instanceId, subject, version: got.version }))?.schemaText ?? '';
      types = binaryFieldTypes(row.schemaType, text);
    } catch {
      // Without the text the fields are listed by name only.
    }
    return { ...named, version: got.version ?? null, fields: got.fields || [], types };
  } catch {
    return named;
  }
}

// Only the newest answer for the open topic lands, like `loadTopicAccess`.
// The pattern is read once per pattern the topic uses.
async function loadTopicHiding(name) {
  const instanceId = state.instanceId;
  const turn = ++hidingTurn;
  const current = () => hidingTurn === turn && state.instanceId === instanceId && state.view?.name === name;
  const topic = state.detail?.topic;
  const schemaFor = topic?.schemaId || '';
  const kept = state.hiding.topic === name && state.hiding.schemaSettled && state.hiding.schemaFor === schemaFor
    && schemaKind(state.hiding.schema?.schemaType) !== 'binary';
  const iid = requireInstanceId(instanceId);
  const [policies, schema, key] = await Promise.allSettled([
    busCall('busFieldPolicyListRequest', { instanceId: iid, topic: name }),
    kept ? Promise.resolve(state.hiding.schema) : fetchFieldSchema(iid, topic),
    // Only the instance administrator may read the organization's hash key.
    canAdmin() ? busCall('busFieldHashKeyInfoRequest', { instanceId: iid }) : Promise.resolve(null),
  ]);
  if (!current()) return;
  const next = freshHiding(name);
  next.schema = schema.status === 'fulfilled' ? schema.value : { failed: true };
  next.schemaFor = schemaFor;
  next.schemaSettled = true;
  if (policies.status === 'fulfilled') next.policies = policies.value?.policies || [];
  else next.policiesError = describeBusError(policies.reason);
  if (key.status === 'fulfilled') next.hashKey = key.value ? { info: key.value.key ?? null, error: null } : null;
  else next.hashKey = { info: null, error: describeBusError(key.reason) };
  // A failed reload keeps what the section showed.
  if (!next.policies && state.hiding.topic === name && state.hiding.policies) {
    next.policies = state.hiding.policies;
    next.policiesError = null;
  }
  if (next.hashKey?.error && state.hiding.topic === name && state.hiding.hashKey?.info) next.hashKey = state.hiding.hashKey;
  state.hiding = next;
  renderPanel();
}

// A window of the data-hiding rules asked for from outside them (a bridge's "Podgląd jak widzi mostek", the journal
// card's rule for the bridge's key), opened when the section's data is in.
let pendingPreview = null;

function runPendingPreview() {
  const pending = pendingPreview;
  if (!pending || state.view?.kind !== 'topic-detail' || state.view.name !== pending.topic) return;
  if (state.detail?.access?.canAdmin !== true || state.hiding.topic !== pending.topic || !state.hiding.policies) return;
  if (pending.action.kind === 'hiding-add' && !state.hiding.schemaSettled) return;
  pendingPreview = null;
  openHidingWindow(pending.topic, pending.action);
}

function openHidingWindow(name, action) {
  const detail = state.detail;
  const hiding = state.hiding;
  if (!detail?.access?.canAdmin || !hiding.policies || hiding.topic !== name) return;
  const instanceId = requireInstanceId(state.instanceId);
  const source = fieldSource({
    format: topicFormat(detail.topic.contentType),
    schema: hiding.schema,
    contentType: detail.topic.contentType,
    binaryActions: state.capabilities?.binaryFieldActions,
  });
  // The messages of a topic with a binary pattern are bytes whatever its content type says.
  const format = source.mode === 'binary' || source.reason === 'withdrawn' ? 'binary' : topicFormat(detail.topic.contentType);
  const still = () => state.instanceId === instanceId && state.view?.name === name;
  const directory = ({ kind, query }) => busCall('busSubjectDirectoryRequest', { instanceId, kind, query });
  const loadRecordSchema = recordSchemaLoader(instanceId);
  if (action.kind === 'hiding-preview') {
    if (!accessHere(detail, state.nodeEnvironment).canRead || !previewAvailable(source)) return;
    openHidingPreview({
      instanceId,
      topic: name,
      partitionCount: detail.topic.partitions ?? 1,
      source,
      directory,
      loadPartitions: async () => (await busCall('busTopicDetailRequest', { instanceId, name }))?.partitions || [],
      preview: (request) => busCall('busFieldPolicyPreviewRequest', request),
      loadRecordSchema,
      format,
      describeError: describeBusError,
      initialSubject: action.subject || null,
    });
    return;
  }
  if (action.kind === 'hiding-key') {
    openHashKeyWindow(name);
    return;
  }
  if (!hiding.schemaSettled) return;
  const rules = policyRows(hiding.policies);
  // Several requests may have gone through before one was refused: the
  // section shows what the server holds either way.
  const reloadAfter = (send) => async (request) => {
    try {
      return await send(request);
    } finally {
      if (still()) loadTopicHiding(name);
    }
  };
  const ctx = {
    instanceId,
    topic: name,
    format,
    source,
    rules,
    fieldActions: state.capabilities?.fieldActions || [],
    directory,
    setPolicy: reloadAfter((request) => busCall('busFieldPolicySetRequest', request)),
    deleteRule: reloadAfter((request) => busCall('busFieldPolicyDeleteRequest', request)),
    describeError: describeBusError,
    onSaved: async (notice) => {
      if (!still()) return;
      state.detailNotice = { section: 'hiding', tone: notice.tone || 'success', title: notice.title, text: notice.text };
      await loadTopicHiding(name);
    },
  };
  if (action.kind === 'hiding-add') {
    if (source.mode !== 'blocked') openHidingAdd({ ...ctx, initialSubject: action.subject || null });
    return;
  }
  const row = rules.find((r) => r.key === action.rule);
  if (!row) return;
  if (action.kind === 'hiding-change') openHidingChange(row, ctx);
  else if (action.kind === 'hiding-remove') openHidingRemove(row, ctx);
}

// "Zmień klucz haszowania" (instance administrator only, like the server's
// `gate_admin`): the key is read fresh so the window shows - and the request
// names - the version that is stored now, and a key that cannot be read is
// told on the section instead of opening a window about a key nobody saw.
async function openHashKeyWindow(name) {
  if (!canAdmin() || state.view?.name !== name) return;
  const instanceId = requireInstanceId(state.instanceId);
  const still = () => state.instanceId === instanceId && state.view?.name === name;
  const orgName = capabilityOrgName();
  const fail = (err) => {
    if (!still()) return;
    state.detailNotice = { section: 'hiding', tone: 'danger', title: T('hiding.key.failed_title'), text: describeBusError(err) };
    renderPanel();
  };
  let info;
  try {
    info = (await busCall('busFieldHashKeyInfoRequest', { instanceId }))?.key;
  } catch (err) {
    fail(err);
    return;
  }
  if (!still()) return;
  if (!info?.exists) {
    loadTopicHiding(name);
    return;
  }
  openHashKeyRotate({
    info,
    orgName,
    rotate: (expectedKeyVersion) => busCall('busFieldHashKeyRotateRequest', { instanceId, expectedKeyVersion }),
    // Somebody rotated first: the window takes the key as it is now, and so does the section behind it.
    reload: async () => {
      const key = (await busCall('busFieldHashKeyInfoRequest', { instanceId }))?.key;
      if (still()) loadTopicHiding(name);
      return key;
    },
    describeError: (err) => {
      // Somebody rotated first (or the button was pressed twice): the section shows the key as it is now.
      if (/\bbus\.field_hash_key_changed\b/.test(String(err?.message ?? '')) && still()) loadTopicHiding(name);
      return describeBusError(err);
    },
    onRotated: async (key) => {
      if (!still()) return;
      const notice = rotatedNotice({ key, orgName });
      state.detailNotice = { section: 'hiding', tone: 'success', title: notice.title, text: notice.text };
      await loadTopicHiding(name);
    },
  });
}

// "Przenieś prowadzenie" from a topic's Partycje i kopie (`from = 'topic'`)
// or from Kopie i nody (`from = 'replication'`): the same window over the
// replica list the shell polls; the result lands as a note where it started.
const transferGate = exclusive();

async function openPartitionTransfer(topic, partition, from) {
  const allowed = from === 'topic' ? state.detail?.access?.canAdmin === true : canAdmin();
  if (!allowed) return;
  const replica = (state.shell.replicaTopics || []).find((r) => r.topic === topic)?.partitions?.find((p) => Number(p.partition) === Number(partition));
  if (!replica) return;
  const instanceId = state.instanceId;
  const nodes = state.shell.nodes || [];
  const label = nodeNamer(nodes);
  // The answer from the leader can take a moment: a line says so, and a second click meanwhile opens nothing.
  const context = await transferGate(async () => {
    const busy = toastBusy(T('partitions.checking_leader'));
    try {
      return await transferContext({
        topic,
        partition,
        replica,
        nodes,
        readLeader: () => busCall('busReplicaListRequest', buildReplicaListRequest(instanceId, topic), { targetNodeId: replica.leaderNodeId, timeoutMs: LEADER_WAIT_MS }),
        readPlan: () => busCall('busLeaderBalancePlanRequest', { instanceId: requireInstanceId(instanceId), topic }, { timeoutMs: LEADER_WAIT_MS }),
        describeBlocker: (blocker) => blockerText(blocker, label, pausedConsumers()),
      });
    } finally {
      busy.close();
    }
  });
  if (!context || state.instanceId !== instanceId) return;
  const { row, blockedNote, leaderSilent } = context;
  openLeaderTransfer({
    topic,
    partition,
    choices: transferChoices(row, nodes),
    blockedNote,
    leaderSilent,
    transfer: (target) => busCall('busLeaderTransferRequest', buildLeaderTransferRequest(instanceId, topic, partition, target)),
    describeError: describeBusError,
    onDone: async ({ label }) => {
      if (state.instanceId !== instanceId) return;
      const text = T('partitions.moved_text', { topic, node: label });
      const moved = (state.shell.replicaTopics || []).find((r) => r.topic === topic)?.partitions || [];
      if (from === 'topic' && state.view?.name === topic) {
        for (const p of moved) state.justMoved.add(Number(p.partition));
        state.detailNotice = { section: 'partitions', tone: 'success', title: T('partitions.moved_title'), text };
      } else if (from === 'replication') {
        for (const p of moved) state.justMoved.add(`${topic}:${p.partition}`);
        state.replicationNotice = { title: T('partitions.moved_title'), text };
      }
      renderPanel();
      await refreshReplicas();
    },
  });
}

// The leading node counts the copies that hold its log, asks them to agree to the new one and only then changes the set:
// a few seconds at worst, and an answer given up on early would leave the outcome unknown.
const FILL_STEP_TIMEOUT_MS = 20_000;

// "Uzupełnij kopie" from a topic's Partycje i kopie (R1): each short partition's change goes to the node that leads it,
// the only one that may add copies; the result lands as a note on the section.
function openFillCopiesWindow(topic) {
  if (state.detail?.access?.canAdmin !== true) return;
  const partitions = (state.shell.replicaTopics || []).find((r) => r.topic === topic)?.partitions || [];
  const short = shortOfCopies([{ topic, partitions }])[0];
  if (!short) return;
  const instanceId = state.instanceId;
  const nodes = state.shell.nodes || [];
  const localId = nodes.find((n) => n.isLocal)?.nodeId || null;
  const atNode = (nodeId) => (nodeId && nodeId !== localId ? { targetNodeId: nodeId } : {});
  openFillCopies({
    topic,
    plan: fillPlan(short.partitions, nodes),
    nodes,
    fill: (step) => busCall(
      'busReassignRequest',
      { instanceId: requireInstanceId(instanceId), topic, partition: step.partition, replicas: step.replicas, expectedLeaderEpoch: step.leaderEpoch },
      { timeoutMs: FILL_STEP_TIMEOUT_MS, ...atNode(step.leaderNodeId) },
    ),
    readRow: async (run) => {
      const answer = await busCall('busReplicaListRequest', buildReplicaListRequest(instanceId, topic), { timeoutMs: REMOTE_READ_MS, ...atNode(run.leaderNodeId) });
      return (answer.partitions || []).find((p) => Number(p.partition) === run.partition) || null;
    },
    describeError: describeBusError,
    onDone: async ({ filled }) => {
      if (state.instanceId !== instanceId) return;
      if (state.view?.name === topic) {
        state.detailNotice = { section: 'partitions', tone: 'success', title: T('partitions.filled_title'), text: T('partitions.filled_text', { count: fmtCount(filled.length), n: filled.length, topic }) };
      }
      renderPanel();
      await refreshReplicas();
    },
  });
}

// A short "checking" line while the leader is asked (a second click meanwhile opens nothing).
function toastBusy(text) {
  const el = document.createElement('div');
  el.className = 'tb-busy-toast';
  el.setAttribute('role', 'status');
  el.innerHTML = `<tf-spinner size="sm"></tf-spinner><span></span>`;
  el.querySelector('span').textContent = text;
  document.body.appendChild(el);
  return { close: () => el.remove() };
}

// The consumers that are paused, by name and topic: what a refused move of a topic names.
function pausedConsumers() {
  return consumerRows({ groups: state.groups, stats: state.stats, nowMs: Date.now(), bridges: bridgesWithRoutes() }).filter((r) => r.paused).map((r) => ({ label: r.label, topic: r.topic }));
}

// "Rozłóż prowadzenie": the plan is asked for when the window opens and the
// moves shown are the ones sent back; the window follows the replica lists
// this shell polls (`rebalanceHandle.refresh()` after each).
let rebalanceHandle = null;

// The plan probes the nodes for up to a second or two and asks the leaders; a moved topic waits for its copies.
const PLAN_TIMEOUT_MS = 30_000;
// Apply re-plans for up to 20 s, then moves the topics one after another, each with a catch-up wait and a rollback.
const APPLY_BASE_MS = 20_000;
const APPLY_PER_MOVE_MS = 15_000;
const applyTimeoutMs = (moves) => Math.max(120_000, APPLY_BASE_MS + moves * APPLY_PER_MOVE_MS);

function openRebalance() {
  if (!canAdmin() || rebalanceHandle) return;
  const instanceId = state.instanceId;
  rebalanceHandle = openRebalanceWindow({
    instanceLabel: state.instanceLabel,
    loadPlan: () => busCall('busLeaderBalancePlanRequest', { instanceId: requireInstanceId(instanceId) }, { timeoutMs: PLAN_TIMEOUT_MS }),
    apply: async (moves) => (await busCall('busLeaderBalanceApplyRequest', { instanceId: requireInstanceId(instanceId), moves }, { timeoutMs: applyTimeoutMs(moves.length) })).results || [],
    observe: () => ({
      nodes: state.shell.nodes || [],
      replicaTopics: state.shell.replicaTopics || [],
      topics: state.topics,
      leaderReturn: state.shell.leaderReturn,
      pausedConsumers: pausedConsumers(),
    }),
    describeError: describeBusError,
    onDone: async ({ moved, total, unknown }) => {
      if (state.instanceId !== instanceId) return;
      state.justMoved = new Set();
      if (!unknown && moved > 0) {
        state.replicationNotice = moved === total
          ? { title: T('rebalance.result_ok_title'), text: T('rebalance.result_ok_text', { count: fmtCount(moved), n: moved }) }
          : { tone: 'warning', title: T('rebalance.result_title', { done: fmtCount(moved), total: fmtCount(total), n: total }), text: T('rebalance.result_partial_notice') };
      }
      renderPanel();
      await refreshReplicas();
    },
  });
  rebalanceHandle.win.addEventListener('closed', () => { rebalanceHandle = null; });
}

async function setLeaderReturn(enabled) {
  if (!state.platformAdmin || state.leaderReturnPending) return;
  const instanceId = state.instanceId;
  const previous = state.shell.leaderReturn;
  state.shell.leaderReturn = enabled;
  state.leaderReturnPending = true;
  state.replicationNotice = null;
  try {
    await ApiBinary.action('settingsUpdateRequest', { entries: [{ key: leaderReturnKey(instanceId), value: leaderReturnValue(enabled), isSecret: false }] });
  } catch (err) {
    if (state.instanceId === instanceId) {
      state.shell.leaderReturn = previous;
      state.replicationNotice = { tone: 'danger', title: T('replication.return_title'), text: T('replication.return_error', { error: describeBusError(err) }) };
    }
  } finally {
    state.leaderReturnPending = false;
  }
  if (state.instanceId === instanceId) renderPanel();
}

// =============================================================================
// Kopie i nody (T10): modules/tentabus/replication.js over the replica lists
// the shell polls.
// =============================================================================

const replicationContext = {
  view() {
    const sh = state.shell;
    return {
      nodes: shellNodes(),
      replicaTopics: sh.replicaTopics,
      replicasUnread: sh.replicasUnread,
      failovers: sh.failovers,
      failoversIncomplete: sh.failoversIncomplete,
      topics: state.topics,
      canAdmin: canAdmin(),
      notice: state.replicationNotice,
      justMoved: state.justMoved,
      leaderReturn: sh.leaderReturn,
      platformAdmin: state.platformAdmin,
      reachableSince: sh.reachableSince,
      nowMs: Date.now(),
    };
  },
  go(action) {
    if (action.kind === 'topic') { setTab('topics'); openTopicDetail(action.topic, 'partitions'); }
    else if (action.kind === 'transfer') openPartitionTransfer(action.topic, action.partition, 'replication');
    else if (action.kind === 'rebalance') openRebalance();
    else if (action.kind === 'leader-return') setLeaderReturn(action.enabled);
  },
};

// =============================================================================
// Odbiorcy (T05): the list lives in modules/tentabus/consumers.js, a
// consumer's page in consumer-detail.js and the "Przesuń" window in
// offset-move.js; the shell loads the data and says where each move leads.
// =============================================================================

async function loadGroups() {
  const instanceId = state.instanceId;
  try {
    const groups = (await busCall('busGroupListRequest', { instanceId: requireInstanceId(instanceId) })).groups;
    if (state.instanceId !== instanceId) return;
    state.groups = (groups || []).filter((g) => !isInternalGroupId(g.group));
    state.groupsError = null;
  } catch (err) {
    if (state.instanceId !== instanceId) return;
    // The last list stays on screen; a list never loaded shows the failure.
    state.groupsError = err;
  }
  if (state.tab === 'groups' && !state.view) renderPanel();
}

const consumersContext = {
  view() {
    return {
      groups: state.groupsError && !state.groups ? null : state.groups,
      error: state.groupsError,
      errorKind: state.groupsError ? loadErrorKind(state.groupsError) : null,
      stats: state.stats,
      bridges: bridgesWithRoutes(),
      instanceLabel: state.instanceLabel,
      notice: null,
      nodes: state.shell.nodes || [],
      replicaTopics: state.shell.replicaTopics,
      nowMs: Date.now(),
    };
  },
  go(action) {
    if (action.kind === 'open') openConsumer(action.group, action.topic);
    else if (action.kind === 'pause' || action.kind === 'resume') toggleConsumerPause(action.group, action.topic, action.kind === 'pause');
    else if (action.kind === 'retry') { state.groupsError = null; state.groups = null; renderPanel(); loadGroups(); }
  },
};

function openConsumer(group, topic, section = CONSUMER_SECTIONS[0]) {
  const same = state.view?.kind === 'consumer-detail' && state.view.group === group && state.view.topic === topic;
  if (state.view?.kind === 'topic-detail') closeTopicDetail();
  else if (state.view?.kind === 'schema-detail') closeSchema();
  if (!same) {
    closeConsumer();
    consumerDlqDue = true;
  }
  state.tab = 'groups';
  state.view = { kind: 'consumer-detail', group, topic, section: CONSUMER_SECTIONS.includes(section) ? section : CONSUMER_SECTIONS[0] };
  renderPanel();
  loadConsumer(consumerKey(group, topic));
}

function closeConsumer() {
  if (state.view?.kind === 'consumer-detail') state.view = null;
  state.consumer = null;
  state.consumerError = null;
  state.consumerNotice = null;
  state.consumerMoved = new Set();
  state.consumerBusy = false;
  consumerFlowGraphs.clear();
}

// Everything the consumer's page shows, in one answer: the consumer itself
// (reading places, how it confirms), its topic (rights, who administers it,
// the oldest numbers kept, retries), its own unprocessed messages among the
// newest page of the topic's, and its recent lag samples (whether the backlog
// still grows). Only the consumer itself is required; the rest degrades to
// "unknown" on the page.
//
// Reading the unprocessed messages is a message read the server audits
// (`bus.messages.browse`, one row per partition), so it happens when the
// page opens and on "Odśwież" - not on every poll, where the count it gives
// would cost a stream of audit rows the reader never asked for.
let consumerDlqDue = true;

// The graphs of the flows that read the bus, by flow id: which flow reads as a consumer
// is decided from them, and a graph is read once, not on every poll.
const consumerFlowGraphs = new Map();

async function fetchConsumer(instanceId, group, topic) {
  const iid = requireInstanceId(instanceId);
  const [groupResp, topicDetail] = await Promise.all([
    busCall('busGroupDetailRequest', { instanceId: iid, group, topic }),
    busCall('busTopicDetailRequest', { instanceId: iid, name: topic }).catch(() => null),
  ]);
  const nowMs = Date.now();
  const readDlq = consumerDlqDue || !state.consumer?.dlq;
  consumerDlqDue = false;
  const [dlqResp, history] = await Promise.allSettled([
    !readDlq ? Promise.resolve(null)
      : topicDetail?.access?.canRead
      ? busCall('busDlqListRequest', { instanceId: iid, sourceTopic: topic, limit: UNPROCESSED_PAGE, newestFirst: true })
      : Promise.reject(new Error('no read access')),
    busCall('busLagHistoryRequest', { instanceId: iid, group, topic, sinceMs: nowMs - 10 * 60_000 }),
  ]);
  let dlq = null;
  let dlqFromReplica = !readDlq && state.consumer?.dlqFromReplica === true;
  if (!readDlq) dlq = state.consumer?.dlq ?? null;
  else if (dlqResp.status === 'fulfilled') {
    dlqFromReplica = (dlqResp.value?.result?.partitions || []).some((p) => p.fromReplica === true);
    dlq = consumerDlq({ records: dlqResp.value?.result?.records, hasMore: dlqResp.value?.result?.hasMore, group, nowMs });
  } else if (busErrorCode(dlqResp.reason?.message) === 'topic_not_found') {
    // The topic has never had an unprocessed message: nothing is this consumer's.
    dlq = consumerDlq({ records: [], hasMore: false, group, nowMs });
  }
  const series = history.status === 'fulfilled'
    ? (history.value?.groups || []).find((x) => x.group === group && x.topic === topic)
    : null;
  const sla = await loadConsumerSla({
    group,
    topic,
    instanceId: iid,
    call: (kind, payload, options) => ApiBinary.action(kind, payload, options),
    flows: readFlowList,
    nodes: () => ApiBinary.list('meshNodeListRequest', { arrayKey: 'nodes' }),
    cache: consumerFlowGraphs,
  })
    .catch(() => null);
  return { detail: groupResp?.detail, topicDetail, dlq, samples: series?.samples || [], sla, dlqFromReplica, fromReplica: groupResp?.detail?.fromReplica === true || series?.fromReplica === true || dlqFromReplica };
}

// A failed reload keeps the page it already shows (the header says the data
// is old); only a consumer never loaded, or one gone since, shows the failure.
function consumerLoaderContext() {
  return {
    instanceId: state.instanceId,
    name: state.view?.kind === 'consumer-detail' ? consumerKey(state.view.group, state.view.topic) : null,
  };
}

const loadConsumer = topicDetailLoader({
  fetch: (instanceId, key) => {
    const [group, topic] = key.split('\u0000');
    return fetchConsumer(instanceId, group, topic);
  },
  context: consumerLoaderContext,
  apply({ detail, error }) {
    if (!error) {
      state.consumer = detail;
      state.consumerError = null;
      paintCrumbs();
    } else {
      const missing = busErrorCode(error?.message) === 'group_not_found';
      if (state.consumer && !missing) return;
      if (missing) state.consumer = null;
      state.consumerError = error;
    }
    renderPanel();
  },
});

const consumerContext = {
  view() {
    const v = state.view;
    return {
      group: v.group,
      label: groupLabel(v.group, bridgesWithRoutes(), state.stats?.groups),
      topic: v.topic,
      section: v.section,
      data: state.consumer,
      error: state.consumerError,
      errorKind: state.consumerError ? loadErrorKind(state.consumerError) : null,
      stats: state.stats,
      notice: state.consumerNotice,
      justMoved: state.consumerMoved,
      nodes: state.shell.nodes || [],
      replicaTopics: state.shell.replicaTopics,
      busy: state.consumerBusy,
      bridgeLock: Bridge.orphanBridgeGroup(v.group, bridgesWithRoutes()) ? null : Bridge.bridgeOfGroup(v.group, bridgesWithRoutes()),
      bridgeOrphan: Bridge.orphanBridgeGroup(v.group, bridgesWithRoutes()),
      instanceLabel: state.instanceLabel,
      nowMs: Date.now(),
    };
  },
  go(action) {
    const v = state.view;
    if (v?.kind !== 'consumer-detail') return;
    if (action.kind === 'back') setTab('groups');
    else if (action.kind === 'section') {
      if (!CONSUMER_SECTIONS.includes(action.section) || action.section === v.section) return;
      v.section = action.section;
      state.consumerNotice = null;
      renderPanel();
    } else if (action.kind === 'pause' || action.kind === 'resume') toggleConsumerPause(v.group, v.topic, action.kind === 'pause');
    else if (action.kind === 'move') openConsumerMove(action.partition);
    else if (action.kind === 'topic') { setTab('topics'); openTopicDetail(v.topic, DEFAULT_SECTION); }
    else if (action.kind === 'topic-settings') { setTab('topics'); openTopicDetail(v.topic, 'settings'); }
    else if (action.kind === 'bridge-open') {
      const hit = Bridge.bridgeOfGroup(v.group, state.bridges.list);
      if (hit) { setTab('bridges'); openBridge(hit.bridge.name); }
    }
    else if (action.kind === 'dlq') tabContext.go({ kind: 'dlq', topic: v.topic });
    else if (action.kind === 'sla-policies') Router.navigate('flows', { tab: 'sla' });
    else if (action.kind === 'retry') { state.consumerError = null; renderPanel(); loadConsumer(consumerKey(v.group, v.topic)); }
  },
};

// Where the reader stands: the consumer list, one consumer's page, or elsewhere.
function consumerSurface() {
  if (state.view?.kind === 'consumer-detail') return `page:${consumerKey(state.view.group, state.view.topic)}`;
  return state.tab === 'groups' && !state.view ? 'list' : 'other';
}

// "Wstrzymaj" / "Wznów" from a list row or the consumer's page: both end on
// the consumer's Stan with the result, the way the mockups lead - unless the
// reader has gone elsewhere while the server answered; then a toast only.
async function toggleConsumerPause(group, topic, pause) {
  if (state.consumerBusy) return;
  const instanceId = state.instanceId;
  const surface = consumerSurface();
  state.consumerBusy = true;
  renderPanel();
  try {
    await busCall(pause ? 'busGroupPauseRequest' : 'busGroupResumeRequest', { instanceId: requireInstanceId(instanceId), group, topic });
  } catch (err) {
    state.consumerBusy = false;
    if (state.instanceId !== instanceId) return;
    toast(describeBusError(err), 'error');
    renderPanel();
    return;
  }
  state.consumerBusy = false;
  if (state.instanceId !== instanceId) return;
  // The server has answered: the page shows the new state at once instead of
  // the last poll's until the next one lands.
  for (const g of [...(state.stats?.groups || []), ...(state.groups || [])]) {
    if (g.group === group && g.topic === topic) g.paused = pause;
  }
  const title = T(pause ? 'consumer.paused_title' : 'consumer.resumed_title');
  // The pause is kept by the node that leads the topic's partitions (the
  // server refuses it anywhere else) and is not copied to the other nodes:
  // with copies, a change of leading node lets the consumer read again.
  const copies = (Number(topicByName(topic)?.replicationFactor) || 1) > 1;
  const text = [
    T(pause ? 'consumer.paused_text' : 'consumer.resumed_text', { group: groupLabel(group, bridgesWithRoutes(), state.stats?.groups), topic }),
    pause && copies ? T('consumer.paused_copies') : '',
  ].filter(Boolean).join(' ');
  if (consumerSurface() === surface && surface !== 'other') {
    openConsumer(group, topic, CONSUMER_SECTIONS[0]);
    state.consumerNotice = { section: 'state', tone: 'success', title, text };
  } else {
    toast(title, 'success');
  }
  renderPanel();
  await Promise.all([restartStats(), loadGroups()]);
}

function openConsumerMove(partition) {
  const v = state.view;
  const data = state.consumer;
  if (v?.kind !== 'consumer-detail' || !data?.topicDetail?.access?.canAdmin) return;
  const instanceId = state.instanceId;
  const { group, topic } = v;
  const key = consumerKey(group, topic);
  const live = (state.stats?.groups || []).find((g) => g.group === group && g.topic === topic);
  openOffsetMove({
    // The window names the consumer as its page does ("Mostek x · trasa ..."), never by the raw group id.
    group: consumerLabel(Bridge.groupsWithBridgeLabels([{ ...data.detail, group }], bridgesWithRoutes())[0]),
    places: positionRows({ detail: data.detail, topicPartitions: data.topicDetail.partitions }),
    partition,
    paused: live ? Boolean(live.paused) : Boolean(data.detail.paused),
    replicated: (Number(data.topicDetail.topic?.replicationFactor) || 1) > 1,
    resolveTimestamp: async (p, tsMs) => (await busCall('busOffsetForTimestampRequest', { instanceId: requireInstanceId(instanceId), topic, partition: p, tsMs }))?.offset,
    move: async (req) => (await busCall('busOffsetResetRequest', {
      instanceId: requireInstanceId(instanceId), group, topic, partition: req.partition, mode: req.mode, offset: req.offset, tsMs: req.tsMs,
    }))?.newOffset,
    describeError: describeBusError,
    onMoved: async ({ partition: p, after }) => {
      const here = () => state.instanceId === instanceId && state.view?.kind === 'consumer-detail' && consumerKey(state.view.group, state.view.topic) === key;
      if (!here()) return;
      state.consumerMoved.add(p);
      state.consumerNotice = { section: 'position', tone: 'success', title: T('move.done_title'), text: movedText({ partition: p, after, waiting: null }) };
      renderPanel();
      await loadConsumer(key);
      restartStats();
      if (!here()) return;
      // What waits comes from the answer after the move, not from the numbers
      // the window opened with: the consumer may have read on meanwhile.
      const now = (state.consumer?.detail?.partitions || []).find((x) => Number(x.partition) === p);
      if (now) {
        state.consumerNotice = { section: 'position', tone: 'success', title: T('move.done_title'), text: movedText({ partition: p, after, waiting: Number(now.lag) || 0 }) };
        renderPanel();
      }
    },
  });
}

// =============================================================================
// Nieprzetworzone wiadomości (T06, a topic's section): modules/tentabus/
// unprocessed.js draws them and unprocessed-windows.js holds the windows; the
// shell loads each topic's newest pages and says where each move leads.
//
// Reading unprocessed messages is a message read the server audits
// (`bus.messages.browse`), so a topic's list is asked again only when what
// the stats snapshot counts for it changed since it was asked, on "Odśwież"
// and after a change made here - never on every poll.
// =============================================================================

// Only the newest answer per topic lands: a reload started after a retry
// must not be overwritten by the page asked before it.
const unprocessedTurns = new Map();
// The load each topic has in flight, so a change can wait for the one a
// stats poll already started instead of asking a second time.
const unprocessedLoads = new Map();

/** Asks for `topic`'s newest unprocessed messages, or (`more`) the page after those loaded. */
function loadUnprocessedTopic(topic, options = {}) {
  const load = fetchUnprocessedTopic(topic, options);
  unprocessedLoads.set(topic, load);
  return load;
}

async function fetchUnprocessedTopic(topic, { more = false }) {
  const instanceId = state.instanceId;
  if (!instanceId) return;
  const turn = (unprocessedTurns.get(topic) || 0) + 1;
  unprocessedTurns.set(topic, turn);
  const u = state.unprocessed;
  const prev = u.byTopic.get(topic) || null;
  const total = Number(findTopicStats(state.stats?.topics, topic)?.dlqDepth) || 0;
  if (!more) u.asked.set(topic, total);
  if (!prev && !more) u.byTopic.set(topic, null);
  const fromOffsets = more && prev ? buildFromOffsetsForNextPage(prev.partitions) : [];
  let entry;
  try {
    const { result: resp } = await busCall('busDlqListRequest', {
      instanceId: requireInstanceId(instanceId),
      sourceTopic: topic,
      limit: UNPROCESSED_PAGE,
      newestFirst: true,
      fromOffsets: fromOffsets.length ? fromOffsets : undefined,
    });
    const records = (resp?.records || []).map((r) => unprocessedRecord(topic, r));
    entry = { records: more && prev ? [...prev.records, ...records] : records, hasMore: Boolean(resp?.hasMore), partitions: resp?.partitions || [], fromReplica: (resp?.partitions || []).some((p) => p.fromReplica === true), error: null };
  } catch (err) {
    // A topic whose messages were all processed never needed the store.
    entry = busErrorCode(err?.message) === 'topic_not_found'
      ? { records: [], hasMore: false, partitions: [], error: null }
      : { records: prev?.records || [], hasMore: Boolean(prev?.hasMore), partitions: prev?.partitions || [], error: describeBusError(err) };
  }
  if (state.instanceId !== instanceId || unprocessedTurns.get(topic) !== turn) return;
  u.byTopic.set(topic, entry);
  renderUnprocessedViews();
}

/** What the reader may do with `topic`'s messages, from the topic's own answer. */
async function loadUnprocessedAccess(topic) {
  const instanceId = state.instanceId;
  try {
    const d = await busCall('busTopicDetailRequest', { instanceId: requireInstanceId(instanceId), name: topic });
    if (state.instanceId !== instanceId) return;
    state.unprocessed.access.set(topic, {
      canAdmin: d?.access?.canAdmin === true,
      adminLabels: d?.adminLabels || [],
      maxAttempts: Number(d?.topic?.maxDeliveryAttempts) || null,
    });
  } catch {
    // Without the topic's answer the tile offers no change (fails closed).
    return;
  }
  renderUnprocessedViews();
}

/**
 * Loads what the open unprocessed view needs and is not up to date: on the
 * tab every topic that has unprocessed messages, on a topic's page its own.
 */
function ensureUnprocessed() {
  if (!state.instanceId || !state.stats) return;
  const u = state.unprocessed;
  const stale = (topic, total) => !u.byTopic.has(topic) || u.asked.get(topic) !== total;
  if (state.view?.kind === 'topic-detail') {
    if (currentSection() !== 'dlq') return;
    const topic = state.view.name;
    const total = Number(findTopicStats(state.stats.topics, topic)?.dlqDepth) || 0;
    if (stale(topic, total)) loadUnprocessedTopic(topic);
    return;
  }
  if (state.view || state.tab !== 'dlq') return;
  for (const { topic, total } of unprocessedTopics(state.stats)) {
    if (stale(topic, total)) loadUnprocessedTopic(topic);
    if (!u.access.has(topic)) loadUnprocessedAccess(topic);
  }
}

function renderUnprocessedViews() {
  if ((!state.view && state.tab === 'dlq') || (state.view?.kind === 'topic-detail' && currentSection() === 'dlq')) renderPanel();
}

const unprocessedContext = {
  view() {
    const sh = state.shell;
    return {
      stats: labelledStats(),
      byTopic: state.unprocessed.byTopic,
      access: state.unprocessed.access,
      shown: state.unprocessed.shown,
      notice: state.unprocessed.notice,
      error: sh.statsError,
      errorKind: sh.statsError ? loadErrorKind(sh.statsError) : null,
      instanceLabel: state.instanceLabel,
      groupBridges: bridgesWithRoutes(),
      nowMs: Date.now(),
    };
  },
  go(action) {
    if (action.kind === 'topic') { setTab('topics'); openTopicDetail(action.topic, 'dlq'); }
    else if (action.kind === 'retry-all') openUnprocessedRetryAll(action.topic, 'instance');
    else if (action.kind === 'more') showMoreUnprocessed(null);
    else if (action.kind === 'retry') { state.unprocessed.asked = new Map(); ensureUnprocessed(); }
  },
};

/**
 * "Wczytaj więcej" of the tab (`topic` = null) or of a topic's section: ten
 * more rows, and the next page of a topic once its loaded rows run out.
 */
function showMoreUnprocessed(topic) {
  const u = state.unprocessed;
  if (topic) {
    u.sectionShown += LIST_STEP;
    const entry = u.byTopic.get(topic);
    if (entry && entry.hasMore && entry.records.length < u.sectionShown) loadUnprocessedTopic(topic, { more: true });
  } else {
    u.shown += LIST_STEP;
    const entries = unprocessedTopics(state.stats).map(({ topic: t }) => ({ topic: t, records: u.byTopic.get(t)?.records || [], hasMore: Boolean(u.byTopic.get(t)?.hasMore) }));
    const { rows, pending } = mergeNewest(entries);
    if (pending && rows.length < u.shown) loadUnprocessedTopic(pending, { more: true });
  }
  renderPanel();
}

/** Where a change to `topic`'s messages was made: the tab or the topic's own section. */
function unprocessedSurface(topic) {
  if (state.view?.kind === 'topic-detail' && state.view.name === topic) return 'topic';
  return !state.view && state.tab === 'dlq' ? 'instance' : 'other';
}

// After a retry or discard: the note where it was made, and every counter
// (the header card, the main tab, the section menu, the tiles) from a fresh
// stats snapshot together with the topic's list asked again.
async function afterUnprocessedChange(topic, surface, notice) {
  const instanceId = state.instanceId;
  const u = state.unprocessed;
  const before = unprocessedTurns.get(topic) || 0;
  // The fresh snapshot usually starts the topic's reload itself (its count
  // moved); only a change the count does not show asks again here.
  await restartStats();
  if (state.instanceId !== instanceId) return;
  if ((unprocessedTurns.get(topic) || 0) > before) await unprocessedLoads.get(topic);
  else await loadUnprocessedTopic(topic);
  if (state.instanceId !== instanceId) return;
  const here = unprocessedSurface(topic);
  if (here === 'topic' && surface === 'topic') state.detailNotice = { section: 'dlq', ...notice };
  else if (here === 'instance' && surface === 'instance') u.notice = notice;
  else toast(notice.title, notice.tone === 'success' ? 'success' : 'warning');
  renderPanel();
}

function unprocessedMaxAttempts(topic) {
  if (state.view?.kind === 'topic-detail' && state.view.name === topic && state.detail?.topic) return Number(state.detail.topic.maxDeliveryAttempts) || null;
  return state.unprocessed.access.get(topic)?.maxAttempts ?? null;
}

function unprocessedCanAdmin(topic) {
  if (state.view?.kind === 'topic-detail' && state.view.name === topic) return state.detail?.access?.canAdmin === true;
  return state.unprocessed.access.get(topic)?.canAdmin === true;
}

/** "Pokaż", "Ponów" or "Odrzuć" of one message of `topic` (`key` = its row). */
function openUnprocessedWindow(kind, topic, key) {
  const rec = (state.unprocessed.byTopic.get(topic)?.records || []).find((r) => r.key === key);
  if (!rec) return;
  const canAdmin = unprocessedCanAdmin(topic);
  const instanceId = state.instanceId;
  const surface = unprocessedSurface(topic);
  const maxAttempts = unprocessedMaxAttempts(topic);
  const nowMs = Date.now();
  if (kind === 'view') {
    openUnprocessedView({
      rec,
      loadRecordSchema: recordSchemaLoader(requireInstanceId(instanceId)),
      binaryTopic: topicIsBinary(topic),
      describeError: describeBusError,
      maxAttempts,
      nowMs,
      bridges: bridgesWithRoutes(),
      groups: state.stats?.groups,
      onRetry: canAdmin && canRetry(rec) ? () => openUnprocessedWindow('retry', topic, key) : null,
      onDiscard: canAdmin ? () => openUnprocessedWindow('discard', topic, key) : null,
    });
    return;
  }
  if (!canAdmin) return;
  const coords = { instanceId: requireInstanceId(instanceId), sourceTopic: topic, partition: rec.dlqPartition, offset: rec.dlqOffset };
  const what = messageName(rec, nowMs);
  if (kind === 'retry') {
    const consumers = topicConsumers(overviewStats(), topic);
    openRetryOne({
      rec,
      topic,
      consumers,
      maxAttempts,
      nowMs,
      bridges: bridgesWithRoutes(),
      groups: state.stats?.groups,
      retry: async () => Number((await dlqCall('busDlqRetryRequest', coords))?.accepted),
      describeError: describeBusError,
      describeDetail: describeBusDetail,
      onDone: (accepted) => afterUnprocessedChange(topic, surface, accepted === 0
        ? { tone: 'warning', title: T('unprocessed.retry.rejected_again_title'), text: T('unprocessed.retry.rejected_again_text', { what, topic }) }
        : { tone: 'success', title: T('unprocessed.retry.done_title'), text: `${T('unprocessed.retry.done_text', { what, topic })} ${receiversText(consumers)}` }),
    });
  } else {
    openDiscardOne({
      rec,
      topic,
      discard: () => dlqCall('busDlqDiscardRequest', coords),
      bridges: bridgesWithRoutes(),
      groups: state.stats?.groups,
      describeError: describeBusError,
      onDone: () => afterUnprocessedChange(topic, surface, { tone: 'success', title: T('unprocessed.discard.done_title'), text: T('unprocessed.discard.done_text', { what }) }),
    });
  }
}

/** "Ponów wszystkie" of one topic, from its tile (`instance`) or its section (`topic`). */
function openUnprocessedRetryAll(topic, from) {
  if (!unprocessedCanAdmin(topic)) return;
  const entry = state.unprocessed.byTopic.get(topic);
  if (!entry) return;
  const instanceId = state.instanceId;
  const total = Number(findTopicStats(state.stats?.topics, topic)?.dlqDepth) || 0;
  const plan = retryAllPlan({ total, records: entry.records, hasMore: entry.hasMore });
  if (plan.retryable === 0) return;
  const consumers = topicConsumers(overviewStats(), topic);
  openRetryAll({
    topic,
    plan,
    consumers,
    maxAttempts: unprocessedMaxAttempts(topic),
    retryAll: () => dlqCall('busDlqRetryAllRequest', { instanceId: requireInstanceId(instanceId), sourceTopic: topic, maxRecords: plan.batch }, { timeoutMs: RETRY_ALL_TIMEOUT_MS }),
    describeError: describeBusError,
    describeDetail: describeBusDetail,
    onDone: (resp) => {
      afterUnprocessedChange(topic, from, retryAllDoneNotice({ topic, resp, consumers }));
    },
  });
}

// =============================================================================
// Wzory wiadomości (T08): the list lives in modules/tentabus/schemas.js, a
// pattern's page in schema-detail.js and the windows in schema-windows.js;
// the shell loads the data and says where each move leads. Every change is
// the instance administrator's (`gate_admin` on the server, `canAdmin()`
// here).
// =============================================================================

const schemasContext = {
  view() {
    const sh = state.shell;
    return {
      subjects: sh.subjects,
      error: sh.subjectsError,
      errorKind: sh.subjectsError ? loadErrorKind(sh.subjectsError) : null,
      instanceLabel: state.instanceLabel,
      canAdmin: canAdmin(),
      notice: state.schemasNotice,
    };
  },
  go(action) {
    if (action.kind === 'open') openSchema(action.subject);
    else if (action.kind === 'add') openSchemaAddWindow();
    else if (action.kind === 'delete') openSchemaDeleteWindow(action.subject);
    else if (action.kind === 'delete-blocked') toast(action.reason, 'info');
    else if (action.kind === 'retry') { state.shell.subjectsError = null; renderPanel(); loadSubjects(); }
  },
};

function subjectByName(name) {
  return (state.shell.subjects || []).find((s) => s.subject === name) || null;
}

function openSchema(name) {
  if (state.view?.kind === 'topic-detail') closeTopicDetail();
  else if (state.view?.kind === 'consumer-detail') closeConsumer();
  if (state.view?.kind !== 'schema-detail' || state.view.subject !== name) {
    state.schema = freshSchemaPage();
    dismissCopyToast();
  }
  state.schemasNotice = null;
  state.tab = 'schemas';
  state.view = { kind: 'schema-detail', subject: name };
  renderPanel();
  loadSchemaPage(name);
}

function closeSchema() {
  if (state.view?.kind === 'schema-detail') state.view = null;
  state.schema = freshSchemaPage();
  dismissCopyToast();
}

const openSchemaName = () => (state.view?.kind === 'schema-detail' ? state.view.subject : null);

// The versions and the text of the version the page shows, in one answer. A
// failed reload keeps the page it already shows; the text of one version
// failing leaves the rest of the page standing.
const loadSchemaPage = topicDetailLoader({
  fetch: async (instanceId, name) => {
    const iid = requireInstanceId(instanceId);
    const selected = state.schema.selected;
    const [list, got] = await Promise.all([
      busCall('busSchemaVersionListRequest', { instanceId: iid, subject: name }),
      busCall('busSchemaGetRequest', { instanceId: iid, subject: name, version: selected ?? undefined })
        .then((r) => ({ version: r?.schema?.version ?? selected, text: r?.schemaText ?? '', error: null }), (error) => ({ version: selected, text: null, error })),
    ]);
    return { versions: list?.versions || [], shown: got, selected };
  },
  context: () => ({ instanceId: state.instanceId, name: openSchemaName() }),
  apply({ detail, error }) {
    if (!error) {
      state.schema.versions = detail.versions;
      // A version picked with "Pokaż" while this was out keeps its own text.
      if (detail.selected === state.schema.selected) state.schema.shown = detail.shown;
      state.schema.error = null;
    } else if (!state.schema.versions) {
      state.schema.error = error;
    }
    renderPanel();
  },
});

/** Puts `version`'s text on the page (`null` = the one topics check with). */
async function showSchemaVersion(version) {
  const name = openSchemaName();
  if (!name) return;
  const instanceId = state.instanceId;
  state.schema.selected = version;
  state.schema.shown = { version, text: null, error: null };
  renderPanel();
  let shown;
  try {
    const r = await busCall('busSchemaGetRequest', { instanceId: requireInstanceId(instanceId), subject: name, version: version ?? undefined });
    shown = { version: r?.schema?.version ?? version, text: r?.schemaText ?? '', error: null };
  } catch (error) {
    shown = { version, text: null, error };
  }
  if (state.instanceId !== instanceId || openSchemaName() !== name || state.schema.selected !== version) return;
  state.schema.shown = shown;
  renderPanel();
}

const schemaContext = {
  view() {
    const sh = state.shell;
    const name = state.view.subject;
    const error = state.schema.error || (sh.subjects == null ? sh.subjectsError : null);
    return {
      name,
      info: subjectByName(name),
      subjectsLoaded: sh.subjects != null,
      versions: state.schema.versions,
      shown: state.schema.shown,
      error,
      errorKind: error ? loadErrorKind(error) : null,
      canAdmin: canAdmin(),
      notice: state.schema.notice,
      instanceLabel: state.instanceLabel,
    };
  },
  go(action) {
    const name = openSchemaName();
    if (!name) return;
    if (action.kind === 'back') setTab('schemas');
    else if (action.kind === 'new-version') openNewVersionWindow(name);
    else if (action.kind === 'topic-hiding') { setTab('topics'); openTopicDetail(action.topic, 'hiding'); }
    else if (action.kind === 'withdraw') openSchemaWithdrawWindow(name);
    else if (action.kind === 'withdraw-version') openVersionWithdrawWindow(name, action.version);
    else if (action.kind === 'delete') openSchemaDeleteWindow(name);
    else if (action.kind === 'compat') openSchemaCompatWindow(name);
    else if (action.kind === 'show-version') showSchemaVersion(action.version);
    else if (action.kind === 'retry-text') showSchemaVersion(state.schema.selected);
    else if (action.kind === 'copy' || action.kind === 'download') shareShownText(action.kind, schemaContext.view());
    else if (action.kind === 'retry') {
      state.schema.error = null;
      state.shell.subjectsError = null;
      renderPanel();
      loadSubjects();
      loadSchemaPage(name);
    }
  },
};


// =============================================================================
// Mostki (TB-07 M5-UI-1): bridges to outside systems. Reading and changing
// them both need `bus.bridge` and the organisation Admin role, so a refused
// list means the reader sees the explanation and nothing else.
// =============================================================================

let bridgeTurn = 0;
let bridgeListTurn = 0;
let bridgePolicyKey = '';

const bridgeCall = bridgeApi({ call: busCall, instanceId: () => requireInstanceId(state.instanceId) });
const bridgeNodeName = (id, label = '') => (id ? statsNodeName(id, label) : label);

function describeBridgeError(err) {
  if (/\bbus\.bridge_changed\b/.test(String(err?.message))) loadBridgeDetail({ force: true });
  return Bridge.bridgeErrorText(err?.message, bridgeNodeName) || describeBusError(err);
}

async function loadBridges() {
  const instanceId = state.instanceId;
  if (!instanceId) return;
  const turn = ++bridgeListTurn;
  const bridges = state.bridges;
  try {
    const answer = await bridgeCall.list();
    if (state.instanceId !== instanceId || turn !== bridgeListTurn) return;
    const list = answer.bridges || [];
    for (const b of list) {
      const rate = Bridge.rateBetween(bridges.prev.get(b.bridgeId), b);
      if (rate != null) bridges.rates.set(b.bridgeId, rate);
      const before = bridges.prev.get(b.bridgeId);
      if (!before || Number(b.reportedAtMs) > Number(before.reportedAtMs)) bridges.prev.set(b.bridgeId, { reportedAtMs: b.reportedAtMs, msgsTotal: b.msgsTotal });
    }
    for (const id of [...bridges.rates.keys()]) if (!list.some((b) => b.bridgeId === id)) { bridges.rates.delete(id); bridges.prev.delete(id); }
    bridges.list = list.map((b) => Bridge.rowWhileStarting(Bridge.rowAsShown(b), bridges.starting.get(b.bridgeId)));
    bridges.blockers = answer.blockers || [];
    bridges.error = null;
    bridges.denied = false;
  } catch (err) {
    if (state.instanceId !== instanceId || turn !== bridgeListTurn) return;
    if (loadErrorKind(err) === 'denied') {
      bridges.denied = true;
      bridges.list = null;
    } else bridges.error = err;
  }
  bridges.loaded = true;
  paintShell();
  if (state.view?.kind === 'topic-detail' || state.view?.kind === 'consumer-detail' || state.tab === 'groups' || state.tab === 'overview' || state.tab === 'dlq') ensureBridgeDetails();
  if (state.view?.kind === 'bridge-detail' && !state.bridge.detail) loadBridgeDetail();
  else if ((state.tab === 'bridges' && !state.view) || state.tab === 'overview') renderPanel();
}

// A topic's Dostęp names its bridges with their routes on it: each bridge's detail is read once and again when it changed.
async function ensureBridgeDetails() {
  const instanceId = state.instanceId;
  const stale = (state.bridges.list || []).filter((b) => state.bridgeDetails.get(b.bridgeId)?.updatedAtMs !== b.updatedAtMs);
  if (!stale.length) return;
  await Promise.all(stale.map(async (b) => {
    try {
      const detail = await bridgeCall.get(b.bridgeId);
      if (state.instanceId === instanceId) state.bridgeDetails.set(b.bridgeId, detail);
    } catch { /* the row shows no routes until the next poll */ }
  }));
  if (state.instanceId === instanceId && (state.view?.kind === 'topic-detail' || state.view?.kind === 'consumer-detail' || ((state.tab === 'groups' || state.tab === 'overview' || state.tab === 'dlq') && !state.view))) renderPanel();
}

// The list's bridges with the routes of their stored configs (known once the detail has been read): a bridge's consumer is named by its route.
// `null` until the list is loaded: a group is not called an orphan before the bridges are known.
const bridgesWithRoutes = () => (state.bridges.list ? state.bridges.list.map((b) => ({ ...b, routes: state.bridgeDetails.get(b.bridgeId)?.config?.routes || [], routesKnown: state.bridgeDetails.has(b.bridgeId) })) : null);

const bridgeRow = (name) => (state.bridges.list || []).find((b) => b.name === name) || null;

const bridgesContext = {
  view() {
    const b = state.bridges;
    return {
      bridges: b.denied ? null : b.error && !b.list ? null : b.list,
      blockers: b.blockers,
      kinds: state.capabilities.bridgeKinds || [],
      error: b.error,
      errorKind: b.error ? loadErrorKind(b.error) : null,
      denied: b.denied,
      rates: b.rates,
      notice: b.notice,
      nodeName: bridgeNodeName,
      instanceLabel: state.instanceLabel,
      nowMs: Date.now(),
    };
  },
  go(action) {
    if (action.kind === 'open') openBridge(action.name);
    else if (action.kind === 'add') openBridgeCreator();
    else if (action.kind === 'retry') { state.bridges.error = null; state.bridges.denied = false; state.bridges.list = null; renderPanel(); loadBridges(); }
  },
};

// The environment of each topic as the list said it: a route to a topic of another environment never runs.
const bridgeTopicEnvironment = (name) => (state.topics || []).find((t) => t.name === name)?.environment || '';

async function openBridgeCreator(initialKind = null) {
  // A bridge created here takes this node's environment: asked once per opening, never guessed.
  const environment = await nodeEnvironment();
  openBridgeWizard({
    instanceLabel: state.instanceLabel,
    api: bridgeCall,
    kinds: state.capabilities.bridgeKinds || [],
    initialKind,
    call: busCall,
    instanceId: () => requireInstanceId(state.instanceId),
    topics: bridgeTopicNames(),
    hl7Topics: bridgeTopicNames('mllp'),
    topicEnvironment: bridgeTopicEnvironment,
    nodeEnvironment: environment,
    existingNames: (state.bridges.list || []).map((b) => b.name),
    blockers: state.bridges.blockers,
    nodeName: bridgeNodeName,
    describeError: describeBridgeError,
    onCreated: () => loadBridges(),
    onOpen: (created) => { setTab('bridges'); openBridge(created.config.name); },
    onHiding: (topic) => { setTab('topics'); openTopicDetail(topic, 'hiding'); },
  });
}

function openBridge(name, section = BRIDGE_SECTIONS[0]) {
  if (state.view?.kind === 'topic-detail') closeTopicDetail();
  else if (state.view?.kind === 'consumer-detail') closeConsumer();
  else if (state.view?.kind === 'schema-detail') closeSchema();
  if (state.view?.kind !== 'bridge-detail' || state.view.name !== name) {
    state.bridge = freshBridge(name);
    bridgePolicyKey = '';
  }
  state.tab = 'bridges';
  state.view = { kind: 'bridge-detail', name, section: BRIDGE_SECTIONS.includes(section) ? section : BRIDGE_SECTIONS[0] };
  renderPanel();
  loadBridgeDetail({ force: true });
}

function closeBridge() {
  if (state.view?.kind === 'bridge-detail') state.view = null;
  state.bridge = freshBridge();
  bridgeTurn += 1;
}

// The page asks the detail only when the list says it changed (or on demand), and the status on every poll.
async function loadBridgeDetail({ force = false } = {}) {
  const view = state.view;
  if (view?.kind !== 'bridge-detail') return;
  const instanceId = state.instanceId;
  const turn = ++bridgeTurn;
  const live = () => bridgeTurn === turn && state.instanceId === instanceId && state.view?.kind === 'bridge-detail' && state.view.name === view.name;
  const bridge = state.bridge;
  const row = bridgeRow(view.name);
  if (!row) {
    // The list no longer has the bridge (somebody deleted it): the page says it is gone instead of showing stale data.
    if (state.bridges.list) {
      bridge.detail = null;
      bridge.error = new Error('bus.bridge_not_found');
      renderPanel();
    }
    return;
  }
  bridge.id = row.bridgeId;
  const section = view.section;
  try {
    const needDetail = force || !bridge.detail || bridge.detail.updatedAtMs !== row.updatedAtMs;
    const [detail, status] = await Promise.all([
      needDetail ? bridgeCall.get(row.bridgeId) : Promise.resolve(bridge.detail),
      bridgeCall.status(row.bridgeId, { history: section === 'state', journal: section === 'log' }),
    ]);
    if (!live()) return;
    bridge.detail = detail;
    // The consumers' names read the routes from this cache: the page's own read keeps it current.
    state.bridgeDetails.set(detail.bridgeId, detail);
    bridge.status = Bridge.statusWhileStarting(status, state.bridges.starting.get(row.bridgeId));
    // "It will connect shortly" is true only until it has connected.
    if (bridge.notice?.key === 'enabled' && Bridge.stateTone(row.state) === 'ok') bridge.notice = null;
    if (section === 'state') bridge.history = status.history || [];
    if (section === 'log') bridge.journal = status.journal || [];
    bridge.error = null;
    bridge.lastOkMs = Date.now();
    bridge.staleSinceMs = 0;
  } catch (err) {
    if (!live()) return;
    if (!bridge.detail) bridge.error = err;
    else bridge.staleSinceMs = bridge.lastOkMs || Date.now();
  }
  renderPanel();
  if (section === 'access') loadBridgePolicies();
}

// The rules of the bridge's key on the topics of its routes (the rows of Dane i dostęp mark the unused ones).
async function loadBridgePolicies() {
  const bridge = state.bridge;
  const detail = bridge.detail;
  if (!detail?.keyUid) return;
  const topics = [...new Set(detail.config.routes.map((r) => r.topic))].sort();
  const sig = `${detail.bridgeId}:${detail.updatedAtMs}:${topics.join(',')}`;
  if (sig === bridgePolicyKey) return;
  bridgePolicyKey = sig;
  const iid = requireInstanceId(state.instanceId);
  const loaded = new Map();
  await Promise.all(topics.map(async (topic) => {
    try {
      const answer = await busCall('busFieldPolicyListRequest', { instanceId: iid, topic });
      loaded.set(topic, (answer.policies || []).filter((p) => (p.subjectType === 'api_key' && p.subjectId === detail.keyUid) || p.subjectType === 'any'));
    } catch { /* the rows say "see the rules" instead */ }
  }));
  if (state.bridge !== bridge) return;
  bridge.policies = loaded;
  renderPanel();
}

function bridgeFigures() {
  return Bridge.routeFigures(state.bridge.status?.status);
}

const bridgeContext = {
  view() {
    const b = state.bridge;
    const nodes = Bridge.nodeRows(b.status?.status, bridgeNodeName);
    const figures = bridgeFigures();
    const topics = b.detail ? [...new Set(b.detail.config.routes.map((r) => r.topic))] : [];
    const depths = topics.map((t) => findTopicStats(state.stats?.topics, t)?.dlqDepth);
    const row = bridgeRow(state.view?.name);
    const protocol = nodes.find((n) => !n.stale && n.protocol)?.protocol;
    return {
      detail: b.detail,
      staleSinceMs: b.staleSinceMs || 0,
      summary: row,
      nodes,
      figures,
      statusComplete: b.status?.statusComplete,
      history: b.history,
      journal: b.journal,
      policies: b.policies,
      section: state.view?.section || BRIDGE_SECTIONS[0],
      canWrite: !state.bridges.denied,
      rate: row ? state.bridges.rates.get(row.bridgeId) ?? null : null,
      protocolText: Bridge.protocolLabel(protocol),
      unprocessedTotal: state.stats && depths.every((n) => n != null) ? depths.reduce((a, n) => a + Number(n), 0) : null,
      dlqDepth: (t) => findTopicStats(state.stats?.topics, t)?.dlqDepth ?? null,
      error: b.error,
      errorKind: b.error ? (/bridge_not_found/.test(String(b.error.message)) ? 'gone' : loadErrorKind(b.error)) : null,
      notice: b.notice,
      nodeName: bridgeNodeName,
      allTopics: userTopics(state.topics).map((t) => t.name).sort(),
      instanceLabel: state.instanceLabel,
      nowMs: Date.now(),
    };
  },
  go(action) {
    const detail = state.bridge.detail;
    const kind = action.kind;
    if (kind === 'back') { setTab('bridges'); return; }
    if (kind === 'retry') { state.bridge.error = null; renderPanel(); loadBridgeDetail({ force: true }); return; }
    if (kind === 'section' || kind === 'goto-routes' || kind === 'goto-dlq') {
      const routesSection = detail?.config?.kind === 'message_log' ? 'topics' : 'routes';
      const section = kind === 'goto-routes' ? routesSection : kind === 'goto-dlq' ? 'dlq' : action.section;
      if (!BRIDGE_SECTIONS.includes(section) || section === state.view.section) return;
      state.view.section = section;
      state.bridge.notice = null;
      renderPanel();
      loadBridgeDetail();
      return;
    }
    if (kind === 'open_consumers') { setTab('groups'); return; }
    if (kind === 'open-dlq' || kind === 'preview' || kind === 'open-hiding') {
      setTab('topics');
      if (kind === 'preview' && detail?.keyUid) {
        // The preview opens by itself on the bridge's key once the topic's rules have loaded.
        pendingPreview = { topic: action.topic, action: { kind: 'hiding-preview', subject: { subjectType: 'api_key', subjectId: detail.keyUid, label: detail.config.name, bridgeName: detail.config.name } } };
      }
      openTopicDetail(action.topic, kind === 'open-dlq' ? 'dlq' : 'hiding');
      return;
    }
    if (kind === 'journal-topic') { setTab('topics'); openTopicDetail(action.topic, 'journal'); return; }
    if (!detail) return;
    const common = { api: bridgeCall, detail, describeError: describeBridgeError };
    const done = (key) => (result) => afterBridgeChange(result, key);
    const journal = { call: busCall, instanceId: state.instanceId };
    if (kind === 'journal-script') {
      const { schema, table, username } = Bridge.connectionDraftFromConfig(detail.config);
      openScriptWindow({ ...journal, schema, table, role: username, describeError: describeBridgeError });
    } else if (kind === 'journal-table') openJournalTableWindow({ ...common, ...journal, onDone: done('journal_table') });
    else if (kind === 'test') openTestWindow(common);
    else if (kind === 'pause') openPauseWindow({ ...common, onDone: done('paused') });
    else if (kind === 'enable') openEnableWindow({ ...common, onDone: done('enabled') });
    else if (kind === 'key-disable') {
      openBridgeKeyDisableWindow({
        bridgeName: detail.config.name,
        disable: () => bridgeCall.keySetActive(detail.bridgeId, false),
        describeError: describeBridgeError,
        onDone: (bridge) => done('key_disabled')({ bridge }),
      });
    } else if (kind === 'key-enable') {
      if (keyEnableBusy) return;
      keyEnableBusy = true;
      bridgeCall.keySetActive(detail.bridgeId, true)
        .then((bridge) => done('key_enabled')({ bridge }))
        .catch((err) => toast(describeBridgeError(err), 'error'))
        .finally(() => { keyEnableBusy = false; });
    } else if (kind === 'connection') openConnectionWindow({ ...common, onDone: done('connection') });
    else if (kind === 'password') openPasswordWindow({ ...common, onDone: done('password') });
    else if (kind === 'certificate') openCertificateWindow({ ...common, onDone: done('certificate') });
    // The engine compares a topic's environment with the node's own, so the route window is told that one.
    else if (kind === 'route-add') nodeEnvironment().then((environment) => openRouteWindow({ ...common, topics: bridgeTopicNames(detail.config.kind), topicEnvironment: bridgeTopicEnvironment, nodeEnvironment: environment, onDone: done('route_added') }));
    else if (kind === 'route-edit') {
      const route = detail.config.routes.find((r) => r.routeId === action.routeId);
      if (route) nodeEnvironment().then((environment) => openRouteWindow({ ...common, route, topics: bridgeTopicNames(detail.config.kind), topicEnvironment: bridgeTopicEnvironment, nodeEnvironment: environment, onDone: done('route_changed') }));
    } else if (kind === 'cursor-move') {
      const route = detail.config.routes.find((r) => r.routeId === action.routeId);
      if (route) {
        openCursorMoveWindow({
          ...common,
          route,
          figure: bridgeFigures().get(route.routeId),
          state: bridgeRow(state.view?.name)?.state || '',
          onDone: async () => {
            // The status is read again at once, so the card shows the new positions without waiting for the next poll.
            state.bridge.notice = { key: 'cursor_moved', tone: 'success', title: I18n.t('tentabus_bridges.cursor.done', { route: Bridge.routePlace(route) }), text: '' };
            await loadBridgeDetail({ force: true });
          },
        });
      }
    } else if (kind === 'route-remove') {
      const route = detail.config.routes.find((r) => r.routeId === action.routeId);
      if (route) openRouteRemoveWindow({ ...common, route, onDone: done('route_removed') });
    } else if (kind === 'delete') {
      openDeleteWindow({
        ...common,
        onDone: (removal) => {
          const name = detail.config.name;
          setTab('bridges');
          state.bridges.notice = { tone: 'success', title: I18n.t('tentabus_bridges.notice.deleted', { name }), text: [I18n.t('tentabus_bridges.notice.deleted_text', { rights: removal?.rightsRemoved ?? 0, r: removal?.rightsRemoved ?? 0, policies: removal?.policiesRemoved ?? 0, p: removal?.policiesRemoved ?? 0 }), Bridge.consumersRemovedText(removal?.consumersRemoved), removal?.cursorRemoved ? I18n.t('tentabus_bridges.notice.deleted_cursor') : ''].filter(Boolean).join(' ') };
          loadBridges();
        },
      });
    }
  },
};

let keyEnableBusy = false;
// The topics a route of a bridge can name: a hospital system sends and takes HL7 v2 messages only.
const bridgeTopicNames = (kind = '') => userTopics(state.topics).filter((t) => kind !== 'mllp' || contentKind(t.contentType) === 'hl7v2').map((t) => t.name).sort();

// After a change: the note over the page, the list and the page asked again.
async function afterBridgeChange(result, key) {
  // An address change clears the stored secrets: the notice says they are gone only for the ones that were not typed again.
  const lostSecrets = key === 'connection' && result?.secretsCleared && (result.secretsLost?.length ?? 1) > 0;
  const replaced = key === 'connection' && result?.secretsCleared && !lostSecrets;
  const base = lostSecrets ? I18n.t('tentabus_bridges.notice.connection_cleared') : replaced ? I18n.t('tentabus_bridges.notice.connection_replaced') : I18n.t(`tentabus_bridges.notice.${key}_text`);
  const text = [base, Bridge.consumersRemovedText(result?.consumersRemoved)].filter(Boolean).join(' ');
  if (state.view?.kind === 'bridge-detail') {
    // A multi-step save that stopped half way says exactly what was stored and what was not.
    state.bridge.notice = result?.partial
      ? { key, tone: 'warning', title: I18n.t('tentabus_bridges.notice.partial'), text: Bridge.partialText(result.partial) }
      : { key, tone: lostSecrets ? 'warning' : 'success', title: I18n.t(`tentabus_bridges.notice.${key}`), text };
    if (result?.bridge) state.bridge.detail = result.bridge;
  }
  if (result?.bridge?.bridgeId && result.bridge.config) state.bridgeDetails.set(result.bridge.bridgeId, result.bridge);
  if (key === 'enabled' || key === 'key_enabled') {
    const id = result?.bridge?.bridgeId || state.bridge.detail?.bridgeId;
    if (id) state.bridges.starting.set(id, Date.now());
    pollBridgesFast();
  }
  await loadBridges();
  await loadBridgeDetail({ force: true });
}

// Every context's `go` is a move the user made from a card, alert, link or row.
for (const context of [tabContext, topicsContext, detailContext, replicationContext, consumersContext, consumerContext, unprocessedContext, schemasContext, schemaContext, bridgesContext, bridgeContext]) {
  context.go = intoView(context.go, Router);
}

// After a change made on a pattern's page: the note over the page when the
// reader is still there (else a toast), and the list and the page asked again.
async function afterSchemaChange(name, notice) {
  const instanceId = state.instanceId;
  if (openSchemaName() === name) {
    state.schema.notice = notice;
    state.schema.selected = null;
  } else {
    // The reader is elsewhere, so the toast is all they get: it carries the whole text, warnings included.
    const t = noticeToast(notice);
    toast(t.message, t.kind, t.timeoutMs);
  }
  renderPanel();
  await loadSubjects();
  if (state.instanceId === instanceId && openSchemaName() === name) await loadSchemaPage(name);
}

// Whether a topic that checks with the pattern holds messages (on disk), from the last stats read; unknown reads as no.
function topicsHoldRecords(topics) {
  const stats = state.stats?.topics || [];
  return (topics || []).some((t) => Number(stats.find((s) => s.topic === t)?.totalBytesOnDisk) > 0);
}

// The sentence that records written under the old spelling are not rewritten by a correction, added to a notice.
function withKeptSpellings(notice, added, topics) {
  if (!added.oldSpellingKept?.length) return;
  const kept = keptSpellingsText({ names: added.oldSpellingKept, total: added.oldSpellingKeptTotal, hasRecords: topicsHoldRecords(topics) });
  Object.assign(notice, { tone: 'warning', text: `${notice.text || ''} ${kept}`.trim() });
}

// "Topik wizyty …" or the sentence for a pattern no topic uses.
function usedByText(info, key) {
  const topics = [...(info?.usedByTopics || [])].sort();
  return topics.length ? T(`${key}_used`, { topics: listText(topics), n: topics.length }) : T(`${key}_unused`);
}

function openSchemaAddWindow() {
  if (!canAdmin()) return;
  const instanceId = state.instanceId;
  openSchemaAdd({
    instanceId: requireInstanceId(instanceId),
    schemaTypes: state.capabilities?.schemaTypes || [],
    existingNames: () => (state.shell.subjects || []).map((s) => s.subject),
    register: (request) => busCall('busSchemaRegisterRequest', request),
    describeError: describeBusError,
    onAdded: async (added) => {
      if (state.instanceId !== instanceId) return;
      const notice = addedNotice(added);
      withKeptSpellings(notice, added, (state.shell.subjects || []).find((x) => x.subject === added.subject)?.usedByTopics);
      if (!state.view && state.tab === 'schemas') state.schemasNotice = notice;
      else {
        const t = noticeToast(notice);
        toast(t.message, t.kind, t.timeoutMs);
      }
      await loadSubjects();
    },
  });
  // The names the window refuses come from a list read now, not whenever the tab opened.
  loadSubjects();
}

// The data-hiding rules of the topics that use a pattern, flat, for "Nowa wersja": a topic whose rules
// cannot be read (no right to) is left out, since the window only warns.
async function loadRulesOfTopics(instanceId, topics) {
  const iid = requireInstanceId(instanceId);
  const answers = await Promise.allSettled((topics || []).map(async (topic) => {
    const got = await busCall('busFieldPolicyListRequest', { instanceId: iid, topic });
    return (got?.policies || []).map((p) => ({
      topic, subjectType: p.subjectType, subjectId: p.subjectId, direction: p.direction, fields: p.fields || [], requiredFields: p.requiredFields || [],
      maskedFields: p.maskedFields || [], hashedFields: p.hashedFields || [],
    }));
  }));
  return answers.flatMap((a) => (a.status === 'fulfilled' ? a.value : []));
}

// Set while "Nowa wersja" reads the newest text: a second click does not open a second window.
let newVersionOpening = false;

async function openNewVersionWindow(name) {
  const info = subjectByName(name);
  if (!canAdmin() || !info || info.deprecatedAtMs != null || newVersionOpening) return;
  const instanceId = state.instanceId;
  let latestText = state.schema.shown?.version === info.latestVersion ? state.schema.shown.text : null;
  if (latestText == null && info.latestVersion != null) {
    newVersionOpening = true;
    try {
      latestText = (await busCall('busSchemaGetRequest', { instanceId: requireInstanceId(instanceId), subject: name, version: info.latestVersion }))?.schemaText ?? null;
    } catch (err) {
      // Without the newest text the window would start empty and compare with nothing.
      toast(`${T('schemas.version.load_failed', { version: fmtCount(info.latestVersion) })} ${describeBusError(err)}`, 'error');
      return;
    } finally {
      newVersionOpening = false;
    }
    if (state.instanceId !== instanceId || openSchemaName() !== name) return;
  }
  openSchemaVersion({
    instanceId: requireInstanceId(instanceId),
    subject: info,
    latestText,
    draftText: state.schemaDrafts.get(name) ?? null,
    register: (request) => busCall('busSchemaRegisterRequest', request),
    describeError: describeBusError,
    loadRules: () => loadRulesOfTopics(instanceId, info.usedByTopics),
    renameRules: async (renames) => {
      const iid = requireInstanceId(instanceId);
      let changed = 0;
      try {
        for (const rule of await loadRulesOfTopics(instanceId, info.usedByTopics)) {
          const request = renamedRuleRequest(iid, rule, renames);
          if (!request) continue;
          await busCall('busFieldPolicySetRequest', request);
          changed += 1;
        }
        return changed;
      } catch (err) {
        // The rules already renamed stay renamed; the window says how many.
        throw Object.assign(err, { renamedRules: changed });
      } finally {
        // The open topic page must read the renamed rules, not the ones it already holds.
        if (changed) {
          state.hiding = freshHiding();
          hidingTurn += 1;
        }
      }
    },
    onDraft: (text) => {
      if (text == null) state.schemaDrafts.delete(name);
      else state.schemaDrafts.set(name, text);
    },
    onAdded: ({ version, deduplicated, oldSpellingKept, oldSpellingKeptTotal, ruleRename, ruleRenameDeclined }) => {
      state.schemaDrafts.delete(name);
      if (state.instanceId !== instanceId) return;
      const notice = deduplicated
        ? { tone: 'info', title: T('schemas.version.same_title'), text: T('schemas.version.same_text', { version: fmtCount(version) }) }
        : { tone: 'success', title: T('schemas.version.added_title', { version: fmtCount(version) }), text: usedByText(info, 'schemas.version.added_text') };
      // Records written under the old spelling are not rewritten by a correction; that is said, not implied.
      withKeptSpellings(notice, { oldSpellingKept, oldSpellingKeptTotal }, info.usedByTopics);
      // A change to what is hidden is never silent: it is said here, and a failure of it is not buried under the success.
      if (ruleRename?.error) {
        const failed = ruleRename.renamed ? T('schemas.hidden.rules_rename_partial', { count: ruleRename.renamed, error: ruleRename.error }) : T('schemas.hidden.rules_rename_failed', { error: ruleRename.error });
        Object.assign(notice, { tone: 'warning', text: `${notice.text} ${failed}`.trim() });
      } else if (ruleRename?.renamed) {
        const done = renameOutcome(ruleRename.fields, true);
        notice.text = `${notice.text} ${T('schemas.hidden.rules_renamed', { count: ruleRename.renamed })} ${done.text}`.trim();
        notice.hidingTopics = done.topics;
      }
      // A failed or partial rename leaves rules to correct: the way to them is there too.
      if (ruleRename?.error && ruleRename.fields) notice.hidingTopics = renameOutcome(ruleRename.fields, false).topics;
      // The rules were offered a rename and left as they were: what that did to the readers is said, with a way to the rules.
      if (ruleRenameDeclined?.length) {
        const left = renameOutcome(ruleRenameDeclined, false);
        notice.text = `${notice.text} ${left.text}`.trim();
        notice.hidingTopics = left.topics;
      }
      afterSchemaChange(name, notice);
    },
  });
}

function openSchemaCompatWindow(name) {
  const info = subjectByName(name);
  if (!canAdmin() || !info || info.deprecatedAtMs != null) return;
  const instanceId = state.instanceId;
  openSchemaCompat({
    instanceId: requireInstanceId(instanceId),
    subject: info,
    setCompatibility: (request) => busCall('busSchemaCompatibilitySetRequest', request),
    describeError: describeBusError,
    onSaved: (compatibility) => {
      if (state.instanceId !== instanceId) return;
      afterSchemaChange(name, { tone: 'success', title: T('schemas.compat_window.saved_title'), text: T('schemas.compat_window.saved_text', { compat: compatLabel(compatibility) }) });
    },
  });
}

function openSchemaWithdrawWindow(name) {
  const info = subjectByName(name);
  if (!canAdmin() || !info || info.deprecatedAtMs != null || !state.schema.versions) return;
  const instanceId = state.instanceId;
  openSchemaDeprecate({
    instanceId: requireInstanceId(instanceId),
    subject: info,
    versions: state.schema.versions,
    remove: (request) => busCall('busSchemaDeleteRequest', request),
    describeError: describeBusError,
    onDone: () => {
      state.schemaDrafts.delete(name);
      if (state.instanceId !== instanceId) return;
      afterSchemaChange(name, { tone: 'success', withdrawn: true, title: T('schemas.withdraw.done_title', { name }), text: usedByText(info, 'schemas.withdraw.done_text') });
    },
  });
}

function openVersionWithdrawWindow(name, version) {
  const info = subjectByName(name);
  const versions = state.schema.versions;
  const row = (versions || []).find((v) => v.version === Number(version));
  if (!canAdmin() || !info || info.deprecatedAtMs != null || !row || row.deprecatedAtMs != null) return;
  const instanceId = state.instanceId;
  openVersionDeprecate({
    instanceId: requireInstanceId(instanceId),
    subject: info,
    version: row.version,
    versions,
    remove: (request) => busCall('busSchemaDeleteRequest', request),
    describeError: describeBusError,
    onDone: () => {
      if (state.instanceId !== instanceId) return;
      afterSchemaChange(name, { tone: 'success', title: T('schemas.withdraw_version.done_title', { version: fmtCount(row.version) }), text: T('schemas.withdraw_version.done_text') });
    },
  });
}

// "Usuń…" from the list row or the pattern's page: the result lands over the
// list either way (the page is gone with the pattern).
function openSchemaDeleteWindow(name) {
  const info = subjectByName(name);
  if (!canAdmin() || !info || (info.usedByTopics || []).length) return;
  const instanceId = state.instanceId;
  openSchemaDelete({
    instanceId: requireInstanceId(instanceId),
    subject: info,
    remove: (request) => busCall('busSchemaDeleteRequest', request),
    describeError: describeBusError,
    onDeleted: async () => {
      state.schemaDrafts.delete(name);
      if (state.instanceId !== instanceId) return;
      const notice = { tone: 'success', title: T('schemas.delete.done_title', { name }), text: '' };
      if (openSchemaName() === name) setTab('schemas');
      if (!state.view && state.tab === 'schemas') state.schemasNotice = notice;
      else toast(notice.title, 'success');
      renderPanel();
      await loadSubjects();
    },
  });
}

export default TentaBusScreen;
