#pragma once

#include "llama.h"

#include <stdbool.h>
#include <stddef.h>

struct llama_model;
struct llama_sampler;
struct llama_vocab;

#include "wrapper_utils.h"

#ifdef __cplusplus
extern "C" {
#endif

llama_rs_status llama_rs_json_schema_to_grammar(
    const char * schema_json,
    bool force_gbnf,
    char ** out_grammar);

struct llama_sampler * llama_rs_sampler_init_grammar(
    const struct llama_vocab * vocab,
    const char * grammar_str,
    const char * grammar_root);

struct llama_sampler * llama_rs_sampler_init_grammar_lazy(
    const struct llama_vocab * vocab,
    const char * grammar_str,
    const char * grammar_root,
    const char ** trigger_words,
    size_t num_trigger_words,
    const llama_token * trigger_tokens,
    size_t num_trigger_tokens);

struct llama_sampler * llama_rs_sampler_init_grammar_lazy_patterns(
    const struct llama_vocab * vocab,
    const char * grammar_str,
    const char * grammar_root,
    const char ** trigger_patterns,
    size_t num_trigger_patterns,
    const llama_token * trigger_tokens,
    size_t num_trigger_tokens);

// Renders a conversation with the chat template stored in the model, the way
// llama-server does: the Jinja template decides the turn markers, so a model
// with a format of its own needs no support code on the caller's side.
// `*out_prompt` stays NULL (with status OK) when the model carries no template.
// The rendered text contains special tokens and must be tokenized with
// parse_special = true and add_special = true.
llama_rs_status llama_rs_chat_render(
    const struct llama_model * model,
    const char ** roles,
    const char ** contents,
    size_t num_messages,
    bool enable_thinking,
    char ** out_prompt);

llama_rs_status llama_rs_sampler_accept(struct llama_sampler * sampler, llama_token token);

void llama_rs_string_free(char * ptr);

#ifdef __cplusplus
}
#endif
