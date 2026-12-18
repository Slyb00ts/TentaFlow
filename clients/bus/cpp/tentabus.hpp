// tentabus.hpp - C++17 RAII wrapper over the TentaBus C client (../c).
//
// consume() defaults to CommitMode::Manual: the read commits nothing and the same
// records return until commit() / commit_records() moves the group on
// (at-least-once). CommitMode::Auto lets the node commit before it replies
// (at-most-once). Request bodies always carry a Content-Length.
//
// Header-only; link ../c/tentabus.c (or its object) and libcurl. Errors are
// thrown as tentabus::Error carrying the HTTP status and the node's error.code
// (either error shape the node uses is understood).
#pragma once

#include <cstdint>
#include <cstdlib>
#include <map>
#include <new>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include "../c/tentabus.h"

namespace tentabus {

class Error : public std::runtime_error {
public:
    long http_status = 0;   // 0 when the node never answered
    std::string type;       // error.type; empty for the flat shape
    std::string code;       // error.code or the flat "error" string; "client_<n>" locally
    std::string message;
    long retry_after_s = -1;
    std::string body;       // raw response body

    Error(long status, std::string type_, std::string code_, std::string message_, long retry_after,
          std::string body_)
        : std::runtime_error(Describe(status, code_, message_)),
          http_status(status),
          type(std::move(type_)),
          code(std::move(code_)),
          message(std::move(message_)),
          retry_after_s(retry_after),
          body(std::move(body_)) {}

    bool is_transport() const { return http_status == 0; }

private:
    static std::string Describe(long status, const std::string& code, const std::string& message) {
        return "TentaBus HTTP " + std::to_string(status) + " [" + code + "] " + message;
    }
};

struct Target {
    std::string org_id;
    std::string instance_id;  // empty = deprecated path without an instance
    std::string topic;
};

struct Header {
    std::string name;
    std::string value;  // raw bytes
};

struct Record {
    std::optional<std::string> key;
    std::vector<Header> headers;
    std::string payload;  // raw bytes
};

struct PublishResult {
    uint32_t published = 0, schema_rejected = 0, schema_dropped = 0;
    std::string correlation_id;  // empty when absent
};

struct ConsumedRecord {
    std::string topic;
    uint32_t partition = 0;
    uint64_t offset = 0;
    int64_t timestamp_ms = 0;
    std::optional<std::string> key;
    std::vector<Header> headers;
    std::string payload;
    uint32_t schema_id = 0;
};

enum class CommitMode { Manual, Auto };

// offset is the NEXT offset to read: last processed offset + 1.
struct PartitionOffset {
    uint32_t partition = 0;
    uint64_t offset = 0;
    bool operator==(const PartitionOffset& o) const {
        return partition == o.partition && offset == o.offset;
    }
};

struct RecordSchema {
    std::string subject, schema_type, schema;
    uint32_t version = 0, schema_id = 0;
    bool derived = false;
};

struct RegisterResult {
    long http_status = 0;
    std::string subject;
    uint32_t version = 0, schema_ref_id = 0;
    bool deduplicated = false;
};

struct SchemaVersion {
    std::string subject, content_hash, schema_text;
    uint32_t version = 0, schema_ref_id = 0;
    int64_t created_at_ms = 0;
};

namespace detail {

// std::string from a C string that the C layer may have left NULL.
inline std::string Str(const char* p) { return std::string(p ? p : ""); }

[[noreturn]] inline void Throw(tb_status st, tb_error& err) {
    auto s = [](const char* p) { return Str(p); };
    if (st == TB_ERR_HTTP) {
        Error e(err.http_status, s(err.type), s(err.code), s(err.message), err.retry_after_s,
                s(err.body));
        tb_error_clear(&err);
        throw e;
    }
    std::string detail = Str(err.detail);
    tb_error_clear(&err);
    static const char* names[] = {"ok", "invalid_argument", "out_of_memory", "transport", "http", "parse"};
    throw Error(0, "", std::string("client_") + names[st < 6 ? st : 0], detail, -1, "");
}

inline std::string Bytes(const void* p, size_t n) {
    return p ? std::string(static_cast<const char*>(p), n) : std::string();
}

inline tb_target ToC(const Target& t) {
    return tb_target{t.org_id.c_str(), t.instance_id.empty() ? nullptr : t.instance_id.c_str(),
                     t.topic.c_str()};
}

}  // namespace detail

// How long a client loop waits before retry number `attempt` (0 = the first) of
// a request that answered HTTP `status` with error code `code`; -1 when it must
// not be retried. 429 and 503 are retried, 504 only when `idempotent` (a
// commit), `bus_partially_published` never whatever its status (part of the
// publish is stored: see ParsePartialPublish); at most 5 retries; Retry-After is
// honoured (1 s when absent, one wait capped at 30 s).
inline long RetryDelayMs(long status, const std::string& code, long retry_after_s, int attempt,
                         bool idempotent) {
    return tb_error_retry_delay_ms(status, code.empty() ? nullptr : code.c_str(), retry_after_s,
                                   attempt, idempotent ? 1 : 0);
}

// The form of earlier releases, by the status alone: it cannot tell a partly
// stored publish (500, or 503 / 429 from an older node) from a plain refusal.
[[deprecated("pass the error code: RetryDelayMs(status, code, retry_after_s, attempt, idempotent)")]]
inline long RetryDelayMs(long status, long retry_after_s, int attempt, bool idempotent) {
    return RetryDelayMs(status, std::string(), retry_after_s, attempt, idempotent);
}

// What became of one record of a publish that failed with 500
// `bus_partially_published`.
enum class RecordFate {
    Stored,     // stored in the topic: never send it again
    NotStored,  // no node stored it: it may be sent again
    Uncertain,  // stored or not, in the topic or its DLQ, unknown: left to the caller
    Diverted,   // rejected by the topic schema and stored in its DLQ: never send it again
    Duplicate,  // dropped by the topic's idempotency key, its key is stored or an earlier
                // record of the call carries it: never send it again
};

struct PartialPublish {
    std::string cause;      // error.cause, the code of the step that failed
    long cause_status = 0;  // error.cause_status (429, 503, 504, 500...); 0 when absent
    std::vector<RecordFate> fates;  // one per record of the call, in the order sent
};

// The fate of each of the `count` records a publish sent, read from the
// node's `error.record_states`, when `e` is a `bus_partially_published` error;
// std::nullopt for any other error. Send the NotStored records again only when
// RetryDelayMs(cause_status, cause, ...) allows it. Never send a Diverted one
// again: its copy is in the DLQ. Never send a Duplicate one again: a partition
// leader whose dedup store lacks its key may store it a second time (an earlier
// record of the call with the same key has its own fate). Sending an Uncertain
// record again may store it
// twice, and the topic's idempotency key does not cover it. A body that cannot
// be read, or states that do not match `count`, make every record Uncertain.
inline std::optional<PartialPublish> ParsePartialPublish(const Error& e, size_t count) {
    tb_error err{};
    err.http_status = e.http_status;
    err.code = const_cast<char*>(e.code.c_str());
    err.body = const_cast<char*>(e.body.c_str());
    err.retry_after_s = e.retry_after_s;
    tb_partial_publish p{};
    tb_status st = tb_parse_partial_publish(&err, count, &p);
    if (st == TB_ERR_ARG) return std::nullopt;
    if (st == TB_ERR_MEMORY) throw std::bad_alloc();
    PartialPublish out;
    if (st != TB_OK) {
        out.fates.assign(count, RecordFate::Uncertain);
        return out;
    }
    out.cause = detail::Str(p.cause);
    out.cause_status = p.cause_status;
    for (size_t i = 0; i < p.count; i++) {
        switch (p.fates[i]) {
            case TB_RECORD_STORED: out.fates.push_back(RecordFate::Stored); break;
            case TB_RECORD_NOT_STORED: out.fates.push_back(RecordFate::NotStored); break;
            case TB_RECORD_DIVERTED: out.fates.push_back(RecordFate::Diverted); break;
            case TB_RECORD_DUPLICATE: out.fates.push_back(RecordFate::Duplicate); break;
            default: out.fates.push_back(RecordFate::Uncertain); break;
        }
    }
    tb_partial_publish_clear(&p);
    return out;
}

class Client {
public:
    Client(const std::string& base_url, const std::string& api_key)
        : c_(tb_client_new(base_url.c_str(), api_key.c_str()), &tb_client_free) {
        if (!c_) throw std::runtime_error("tentabus: cannot create client");
    }

    void set_timeout(long seconds) { tb_client_set_timeout(c_.get(), seconds); }

    // TLS. Trust the PEM CA file `path` instead of the system store (a node
    // serving a certificate of its own CA). Throws std::invalid_argument for
    // an empty path; a wrong path surfaces as a transport Error on the first request.
    void set_ca_file(const std::string& path) {
        if (tb_client_set_ca_file(c_.get(), path.c_str()) != TB_OK)
            throw std::invalid_argument("tentabus: CA file path must not be empty");
    }

    // DEVELOPMENT ONLY: switches certificate and host name verification off.
    void set_insecure(bool on) { tb_client_set_insecure(c_.get(), on ? 1 : 0); }

    struct TlsSettings {
        std::string ca_file;  // empty when none is set
        bool insecure = false;
    };
    TlsSettings tls_settings() const {
        const char* ca = nullptr;
        int insecure = 0;
        tb_client_tls_settings(c_.get(), &ca, &insecure);
        return {ca ? ca : "", insecure != 0};
    }

    PublishResult publish(const Target& target, const std::vector<Record>& records,
                          bool create_if_missing = false, const std::string& correlation_id = "") {
        std::vector<std::vector<tb_header>> headers(records.size());
        std::vector<tb_record_in> in(records.size());
        for (size_t i = 0; i < records.size(); i++) {
            for (const auto& h : records[i].headers)
                headers[i].push_back({h.name.c_str(), h.value.data(), h.value.size()});
            in[i] = {records[i].key ? records[i].key->data() : nullptr,
                     records[i].key ? records[i].key->size() : 0, headers[i].data(),
                     headers[i].size(), records[i].payload.data(), records[i].payload.size()};
        }
        tb_target t = detail::ToC(target);
        tb_publish_result out{};
        tb_error err{};
        tb_status st = tb_publish(c_.get(), &t, in.data(), in.size(), create_if_missing,
                                  correlation_id.empty() ? nullptr : correlation_id.c_str(), &out,
                                  &err);
        if (st != TB_OK) detail::Throw(st, err);
        PublishResult r{out.published, out.schema_rejected, out.schema_dropped,
                        out.correlation_id ? out.correlation_id : ""};
        tb_publish_result_clear(&out);
        return r;
    }

    // One long-poll read. max_records <= 0 and wait_ms < 0 mean "server default".
    std::vector<ConsumedRecord> consume(const Target& target, const std::string& group,
                                        int max_records = 0, int wait_ms = -1,
                                        CommitMode mode = CommitMode::Manual) {
        tb_target t = detail::ToC(target);
        tb_consume_result out{};
        tb_error err{};
        tb_status st = tb_consume(c_.get(), &t, group.c_str(), max_records, wait_ms,
                               mode == CommitMode::Auto ? TB_COMMIT_AUTO : TB_COMMIT_MANUAL, &out,
                               &err);
        if (st != TB_OK) detail::Throw(st, err);
        std::vector<ConsumedRecord> records;
        for (size_t i = 0; i < out.count; i++) {
            const tb_record_out& r = out.records[i];
            ConsumedRecord x;
            x.topic = detail::Str(r.topic);
            x.partition = r.partition;
            x.offset = r.offset;
            x.timestamp_ms = r.timestamp_ms;
            if (r.key) x.key = detail::Bytes(r.key, r.key_len);
            for (size_t h = 0; h < r.header_count; h++)
                x.headers.push_back({detail::Str(r.headers[h].name), detail::Bytes(r.headers[h].value, r.headers[h].value_len)});
            x.payload = detail::Bytes(r.payload, r.payload_len);
            x.schema_id = r.schema_id;
            records.push_back(std::move(x));
        }
        tb_consume_result_clear(&out);
        return records;
    }

    // POST .../commit: 1..1024 offsets, each partition once. Idempotent, so the
    // same call can be repeated after a 503 or 504. Returns the group's committed
    // offset per named partition.
    std::vector<PartitionOffset> commit(const Target& target, const std::string& group,
                                        const std::vector<PartitionOffset>& offsets) {
        std::vector<tb_offset> in;
        for (const auto& o : offsets) in.push_back({o.partition, o.offset});
        tb_target t = detail::ToC(target);
        tb_commit_result out{};
        tb_error err{};
        tb_status st = tb_commit(c_.get(), &t, group.c_str(), in.data(), in.size(), &out, &err);
        if (st != TB_OK) detail::Throw(st, err);
        std::vector<PartitionOffset> committed;
        for (size_t i = 0; i < out.count; i++)
            committed.push_back({out.offsets[i].partition, out.offsets[i].offset});
        tb_commit_result_clear(&out);
        return committed;
    }

    // Commits exactly what `batch` contained; an empty batch sends nothing.
    std::vector<PartitionOffset> commit_records(const Target& target, const std::string& group,
                                                const std::vector<ConsumedRecord>& batch);

    RecordSchema record_schema(const Target& target, uint32_t schema_id) {
        tb_target t = detail::ToC(target);
        tb_record_schema out{};
        tb_error err{};
        tb_status st = tb_get_record_schema(c_.get(), &t, schema_id, &out, &err);
        if (st != TB_OK) detail::Throw(st, err);
        RecordSchema r{detail::Str(out.subject), detail::Str(out.schema_type), detail::Str(out.schema), out.version, out.schema_id,
                       out.derived != 0};
        tb_record_schema_clear(&out);
        return r;
    }

    RegisterResult register_schema(const std::string& org_id, const std::string& instance_id,
                                   const std::string& subject, const std::string& schema_type,
                                   const std::string& schema_text,
                                   const std::string& compatibility = "") {
        tb_schema_register_result out{};
        tb_error err{};
        tb_status st = tb_schema_register(c_.get(), org_id.c_str(), instance_id.c_str(),
                                          subject.c_str(), schema_type.c_str(), schema_text.c_str(),
                                          compatibility.empty() ? nullptr : compatibility.c_str(),
                                          &out, &err);
        if (st != TB_OK) detail::Throw(st, err);
        RegisterResult r{out.http_status, detail::Str(out.subject), out.version, out.schema_ref_id,
                         out.deduplicated != 0};
        tb_schema_register_result_clear(&out);
        return r;
    }

    SchemaVersion get_schema(const std::string& org_id, const std::string& instance_id,
                             const std::string& subject, const std::string& version = "latest") {
        tb_schema_version out{};
        tb_error err{};
        tb_status st = tb_schema_get(c_.get(), org_id.c_str(), instance_id.c_str(), subject.c_str(),
                                     version.c_str(), &out, &err);
        if (st != TB_OK) detail::Throw(st, err);
        SchemaVersion r{detail::Str(out.subject), detail::Str(out.content_hash), detail::Str(out.schema_text),
                        out.version, out.schema_ref_id, out.created_at_ms};
        tb_schema_version_clear(&out);
        return r;
    }

private:
    std::unique_ptr<tb_client, decltype(&tb_client_free)> c_;
};

// Helpers over the pure C functions, exposed for tests and custom transports.
inline Error ParseError(long http_status, const std::string& body, long retry_after_s = -1) {
    tb_error err{};
    tb_parse_error(http_status, body.c_str(), retry_after_s, &err);
    try {
        detail::Throw(TB_ERR_HTTP, err);
    } catch (const Error& e) {
        return e;
    }
    throw std::logic_error("unreachable");
}

// max(offset)+1 per partition, ascending by partition.
inline std::vector<PartitionOffset> OffsetsFromRecords(const std::vector<ConsumedRecord>& batch) {
    std::map<uint32_t, uint64_t> next;
    for (const auto& r : batch) {
        uint64_t& n = next[r.partition];
        if (r.offset + 1 > n) n = r.offset + 1;
    }
    std::vector<PartitionOffset> out;
    for (const auto& [p, o] : next) out.push_back({p, o});
    return out;
}

inline std::vector<PartitionOffset> Client::commit_records(
    const Target& target, const std::string& group, const std::vector<ConsumedRecord>& batch) {
    if (batch.empty()) return {};
    return commit(target, group, OffsetsFromRecords(batch));
}

inline std::string TakeC(char* p) {
    if (!p) throw std::bad_alloc();
    std::string out(p);
    free(p);
    return out;
}

// The query a consume sends after org_id.
inline std::string ConsumeQuery(const std::string& group, int max_records, int wait_ms,
                                CommitMode mode = CommitMode::Manual) {
    return TakeC(tb_consume_query(group.c_str(), max_records, wait_ms,
                                  mode == CommitMode::Auto ? TB_COMMIT_AUTO : TB_COMMIT_MANUAL));
}

inline std::string CommitUrl(const std::string& base_url, const Target& target,
                             const std::string& group) {
    tb_target t = detail::ToC(target);
    return TakeC(tb_commit_url(base_url.c_str(), &t, group.c_str()));
}

inline std::string CommitBody(const std::vector<PartitionOffset>& offsets) {
    std::vector<tb_offset> in;
    for (const auto& o : offsets) in.push_back({o.partition, o.offset});
    char* body = nullptr;
    if (tb_build_commit_body(in.data(), in.size(), &body) != TB_OK)
        throw std::invalid_argument("tentabus: empty commit");
    return TakeC(body);
}

inline std::string PublishBody(const std::vector<Record>& records) {
    std::vector<std::vector<tb_header>> headers(records.size());
    std::vector<tb_record_in> in(records.size());
    for (size_t i = 0; i < records.size(); i++) {
        for (const auto& h : records[i].headers)
            headers[i].push_back({h.name.c_str(), h.value.data(), h.value.size()});
        in[i] = {records[i].key ? records[i].key->data() : nullptr,
                 records[i].key ? records[i].key->size() : 0, headers[i].data(), headers[i].size(),
                 records[i].payload.data(), records[i].payload.size()};
    }
    char* body = nullptr;
    if (tb_build_publish_body(in.data(), in.size(), &body) != TB_OK)
        throw std::invalid_argument("tentabus: empty batch");
    std::string out(body);
    free(body);
    return out;
}

}  // namespace tentabus
