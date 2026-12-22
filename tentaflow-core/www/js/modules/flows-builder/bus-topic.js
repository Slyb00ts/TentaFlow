// ===== File: modules/flows-builder/bus-topic.js - what the topic field of a TentaBus block offers and says about the name in it =====
//
// The list holds the topics of the chosen instance that the author may read, as
// the server answers it. A name outside it stays allowed: the flow may write to
// a topic its author cannot read, create one, or compute the name at run time.
// So the note under the field only tells what is known and refuses nothing.

import { I18n } from '/js/i18n.js';
import { approvedTopic, fixedSetting } from './data-protection.js';
import { loadedOptions } from './references.js';

const SOURCE = 'bus_topics';

/** The topics to offer; the one a protection block in front of `node` releases data to leads, with what keeps this node from it. */
export function topicSuggestions(node, graph, instance) {
  const options = loadedOptions(SOURCE, instance)?.options ?? [];
  const approved = graph && instance ? approvedTopic(node, graph, instance) : '';
  if (!approved) return options;
  return [
    { value: approved, label: approved, description: I18n.t('flows_config.topic_note.approved'), ...options.find((option) => option.value === approved) },
    ...options.filter((option) => option.value !== approved),
  ];
}

/** The line under the field `key` whose instance is picked in the field `instanceKey`. */
export function topicNote(config, key, instanceKey) {
  const note = (name) => I18n.t(`flows_config.topic_note.${name}`);
  if (Object.hasOwn(config.input_mapping ?? {}, key)) return note('computed');
  const instance = fixedSetting(config, instanceKey);
  if (!instance) return note('no_instance');
  const known = loadedOptions(SOURCE, instance);
  if (known?.failed) return note('failed');
  if (!known?.options) return I18n.t('common.loading');
  const topic = fixedSetting(config, key);
  if (!topic) return note(known.options.length ? 'pick' : 'none');
  const listed = known.options.find((option) => option.value === topic);
  if (listed) return listed.elsewhere ? I18n.t('flows_config.topic_note.elsewhere', listed.elsewhere) : '';
  return note(config.create_if_missing ? 'unknown_created' : 'unknown');
}
