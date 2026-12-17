// example.cpp - runnable TentaBus C++ example, also a driver for run-interop.sh.
// Same commands, environment and output lines as ../c/example.c, including
// TENTABUS_CA_FILE / TENTABUS_INSECURE=1 (development only) and the retry of
// 429/503 (and 504 of a commit) after Retry-After.
#include <chrono>
#include <thread>
#include <cstdlib>
#include <iostream>
#include <map>

#include "tentabus.hpp"

namespace {

const std::string kLang = "cpp";

std::string Env(const char* name, const char* def = nullptr) {
    const char* v = std::getenv(name);
    if (v && *v) return v;
    if (def) return def;
    std::cerr << "missing environment variable " << name << "\n";
    std::exit(64);
}

const std::string kText =
    "za\xc5\xbc\xc3\xb3\xc5\x82\xc4\x87 \\\"q\\\" \\\\ end";  // zażółć \"q\" \\ end

std::string Base64(const std::string& s) {
    char* e = tb_base64_encode(s.data(), s.size());
    std::string out(e);
    free(e);
    return out;
}

void ApplyTlsEnv(tentabus::Client& c) {
    const char* ca = std::getenv("TENTABUS_CA_FILE");
    if (ca && *ca) c.set_ca_file(ca);
    const char* insecure = std::getenv("TENTABUS_INSECURE");
    if (insecure && std::string(insecure) == "1") {
        std::cerr << "WARNING: TENTABUS_INSECURE=1, TLS verification is off (development only)\n";
        c.set_insecure(true);
    }
}

// Runs `call`, repeating it after the wait the node asks for on 429/503 (and 504
// when `idempotent`); gives the last error up after 5 retries or for any other.
template <typename F>
auto Retrying(bool idempotent, F call) -> decltype(call()) {
    for (int attempt = 0;; attempt++) {
        try {
            return call();
        } catch (const tentabus::Error& e) {
            long ms = tentabus::RetryDelayMs(e.http_status, e.code, e.retry_after_s, attempt, idempotent);
            if (ms < 0) throw;
            std::cerr << "RETRY status=" << e.http_status << " wait_ms=" << ms << "\n";
            std::this_thread::sleep_for(std::chrono::milliseconds(ms));
        }
    }
}

void PrintError(const tentabus::Error& e) {
    std::cout << "ERROR status=" << e.http_status << " code=" << e.code
              << " message=" << e.message << " retry_after=" << e.retry_after_s << "\n";
}

int Publish(tentabus::Client& c, const tentabus::Target& t, const std::string& tag, int count) {
    std::vector<tentabus::Record> recs;
    for (int i = 1; i <= count; i++) {
        tentabus::Record r;
        r.key = kLang + "-" + std::to_string(i);
        r.headers.push_back({"lang", kLang});
        r.payload = "{\"tag\":\"" + tag + "\",\"lang\":\"" + kLang + "\",\"seq\":" +
                    std::to_string(i) + ",\"text\":\"" + kText + "\"}";
        recs.push_back(std::move(r));
    }
    // 429/503 repeat the call. A 500 bus_partially_published is never repeated
    // whole: stored records, records sent to the topic's DLQ and records the
    // topic's idempotency key dropped as duplicates (another partition leader
    // may not know their key) are not sent again; only the records no node
    // stored are, when the cause allows a
    // retry. Uncertain records are not sent again: they may or may not be
    // stored, sending them again may store them twice (the topic's idempotency
    // key does not cover them), so they are left to the caller.
    const bool create = std::getenv("TENTABUS_CREATE") != nullptr;
    uint32_t stored = 0;
    size_t uncertain = 0;
    size_t diverted = 0;
    size_t duplicates = 0;
    for (int attempt = 0;; attempt++) {
        try {
            stored += c.publish(t, recs, create).published;
            break;
        } catch (const tentabus::Error& e) {
            auto partial = tentabus::ParsePartialPublish(e, recs.size());
            long ms = partial ? tentabus::RetryDelayMs(partial->cause_status, partial->cause, -1, attempt, false)
                              : tentabus::RetryDelayMs(e.http_status, e.code, e.retry_after_s, attempt, false);
            if (partial) {
                std::vector<tentabus::Record> resend;
                for (size_t i = 0; i < recs.size(); i++) {
                    if (partial->fates[i] == tentabus::RecordFate::Stored) stored++;
                    if (partial->fates[i] == tentabus::RecordFate::Uncertain) uncertain++;
                    if (partial->fates[i] == tentabus::RecordFate::Diverted) diverted++;
                    if (partial->fates[i] == tentabus::RecordFate::Duplicate) duplicates++;
                    if (partial->fates[i] == tentabus::RecordFate::NotStored) resend.push_back(recs[i]);
                }
                std::cerr << "PARTIAL stored=" << stored << " resend=" << resend.size()
                          << " dlq=" << diverted << " duplicate=" << duplicates
                          << " uncertain=" << uncertain
                          << " cause=" << partial->cause << "\n";
                recs = std::move(resend);
                if (recs.empty()) break;
            }
            if (ms < 0) {
                PrintError(e);
                return 1;
            }
            std::cerr << "RETRY status=" << (partial ? partial->cause_status : e.http_status)
                      << " wait_ms=" << ms << "\n";
            std::this_thread::sleep_for(std::chrono::milliseconds(ms));
        }
    }
    std::cout << "PUBLISHED " << stored << "\n";
    if (diverted) std::cout << "DLQ " << diverted << "\n";
    if (duplicates) std::cout << "DUPLICATE " << duplicates << "\n";
    if (uncertain) {  // the caller decides: check them, or send them again and accept duplicates
        std::cout << "UNCERTAIN " << uncertain << "\n";
        return 5;
    }
    return 0;
}

void PrintCommitted(const std::vector<tentabus::PartitionOffset>& offsets) {
    std::cout << "COMMITTED";
    for (size_t i = 0; i < offsets.size(); i++)
        std::cout << (i ? "," : " ") << offsets[i].partition << "=" << offsets[i].offset;
    std::cout << "\n";
}

bool ParseMode(const std::string& text, tentabus::CommitMode& mode) {
    if (text == "manual") mode = tentabus::CommitMode::Manual;
    else if (text == "auto") mode = tentabus::CommitMode::Auto;
    else return false;
    return true;
}

int Consume(tentabus::Client& c, const tentabus::Target& t, const std::string& group,
            const std::string& tag, int expect, int timeout_s, tentabus::CommitMode mode) {
    const std::string needle = "\"tag\":\"" + tag + "\"";
    int found = 0;
    auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(timeout_s);
    try {
        while (found < expect && std::chrono::steady_clock::now() < deadline) {
            auto batch = Retrying(false, [&] { return c.consume(t, group, 100, 2000, mode); });
            for (const auto& r : batch) {
                if (r.payload.find(needle) == std::string::npos) continue;
                std::string hdr;
                for (const auto& h : r.headers)
                    if (h.name == "lang") hdr = h.value;
                std::cout << "REC key=" << r.key.value_or("") << " hdr=" << hdr
                          << " payload_b64=" << Base64(r.payload) << "\n";
                found++;
            }
            if (mode == tentabus::CommitMode::Manual && !batch.empty())
                PrintCommitted(Retrying(true, [&] { return c.commit_records(t, group, batch); }));
        }
    } catch (const tentabus::Error& e) {
        PrintError(e);
        return 1;
    }
    std::cout << "COUNT " << found << "\n";
    return found >= expect ? 0 : 3;
}

// Two uncommitted polls return the same records; after a commit the third does not.
int Reread(tentabus::Client& c, const tentabus::Target& t, const std::string& group, int wait_ms) {
    auto positions = [](const std::vector<tentabus::ConsumedRecord>& b) {
        std::vector<tentabus::PartitionOffset> p;
        for (const auto& r : b) p.push_back({r.partition, r.offset});
        return p;
    };
    try {
        auto poll = [&] { return Retrying(false, [&] { return c.consume(t, group, 100, wait_ms, tentabus::CommitMode::Manual); }); };
        auto r1 = poll();
        if (r1.empty()) {
            std::cout << "ERROR status=0 code=client_empty message=nothing to reread retry_after=-1\n";
            return 1;
        }
        std::cout << "READ1 " << r1.size() << "\n";
        auto r2 = poll();
        std::cout << "READ2 " << r2.size() << "\n";
        std::cout << "SAME " << (positions(r1) == positions(r2) ? 1 : 0) << "\n";
        PrintCommitted(Retrying(true, [&] { return c.commit_records(t, group, r1); }));
        auto r3 = poll();
        auto first = positions(r1);
        size_t overlap = 0;
        for (const auto& p : positions(r3))
            for (const auto& q : first)
                if (p == q) {
                    overlap++;
                    break;
                }
        std::cout << "READ3 " << r3.size() << "\nOVERLAP " << overlap << "\n";
        return 0;
    } catch (const tentabus::Error& e) {
        PrintError(e);
        return 1;
    }
}

int BadKey(const std::string& url, const tentabus::Target& t) {
    tentabus::Client c(url, "tfk_invalid_key_for_interop_test");
    ApplyTlsEnv(c);
    try {
        tentabus::Record r;
        r.payload = "x";
        c.publish(t, {r});
    } catch (const tentabus::Error& e) {
        if (e.http_status == 401 || e.http_status == 403) {
            PrintError(e);
            return 0;
        }
    }
    std::cout << "UNEXPECTED\n";
    return 2;
}

}  // namespace

int main(int argc, char** argv) {
    std::string url = Env("TENTABUS_URL"), key = Env("TENTABUS_KEY");
    tentabus::Target t{Env("TENTABUS_ORG"), Env("TENTABUS_INSTANCE", ""), Env("TENTABUS_TOPIC")};
    std::string cmd = argc > 1 ? argv[1] : "demo";
    if (cmd == "badkey") return BadKey(url, t);
    tentabus::Client c(url, key);
    ApplyTlsEnv(c);
    try {
        if (cmd == "publish" || cmd == "consume" || cmd == "demo" || cmd == "reread") {
            std::string tag = "demo", group = Env("TENTABUS_GROUP", "example");
            int n = 3, timeout = 30, wait_ms = 500;
            tentabus::CommitMode mode = tentabus::CommitMode::Manual;
            if (!ParseMode(Env("TENTABUS_COMMIT", "manual"), mode)) {
                std::cerr << "TENTABUS_COMMIT must be manual or auto\n";
                return 64;
            }
            for (int i = 2; i + 1 < argc; i += 2) {
                std::string a = argv[i], v = argv[i + 1];
                if (a == "--tag") tag = v;
                else if (a == "--count" || a == "--expect") n = std::atoi(v.c_str());
                else if (a == "--group") group = v;
                else if (a == "--timeout") timeout = std::atoi(v.c_str());
                else if (a == "--wait-ms") wait_ms = std::atoi(v.c_str());
                else if (a == "--commit" && !ParseMode(v, mode)) {
                    std::cerr << "--commit must be manual or auto\n";
                    return 64;
                }
            }
            if (cmd == "reread") return Reread(c, t, group, wait_ms);
            if (cmd == "publish") return Publish(c, t, tag, n);
            if (cmd == "consume") return Consume(c, t, group, tag, n, timeout, mode);
            int rc = Publish(c, t, tag, 3);
            return rc ? rc : Consume(c, t, group, tag, 3, timeout, mode);
        }
        if (cmd == "record-schema" && argc > 2) {
            auto s = c.record_schema(t, static_cast<uint32_t>(std::strtoul(argv[2], nullptr, 10)));
            std::cout << "RECSCHEMA subject=" << s.subject << " type=" << s.schema_type
                      << " version=" << s.version << " id=" << s.schema_id
                      << " derived=" << s.derived << "\nTEXT_B64 " << Base64(s.schema) << "\n";
            return 0;
        }
        if (cmd == "schema-register" && argc > 4) {
            auto r = c.register_schema(t.org_id, t.instance_id, argv[2], argv[3], argv[4],
                                       argc > 5 ? argv[5] : "");
            std::cout << "REGISTERED subject=" << r.subject << " version=" << r.version
                      << " ref_id=" << r.schema_ref_id << " dedup=" << r.deduplicated
                      << " status=" << r.http_status << "\n";
            return 0;
        }
        if (cmd == "schema-get" && argc > 2) {
            auto s = c.get_schema(t.org_id, t.instance_id, argv[2], argc > 3 ? argv[3] : "latest");
            std::cout << "SCHEMA subject=" << s.subject << " version=" << s.version
                      << " ref_id=" << s.schema_ref_id << "\nTEXT_B64 " << Base64(s.schema_text)
                      << "\n";
            return 0;
        }
    } catch (const tentabus::Error& e) {
        PrintError(e);
        return 1;
    }
    std::cerr << "unknown command '" << cmd << "'\n";
    return 64;
}
