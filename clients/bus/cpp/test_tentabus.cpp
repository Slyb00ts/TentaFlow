// Unit tests of the C++ wrapper; no network except one loopback server that
// records the raw bytes of a single request (the Content-Length check).
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cstdio>
#include <fstream>
#include <iostream>
#include <iterator>

#include "tentabus.hpp"

static int failures = 0;
#define CHECK(cond)                                                                 \
    do {                                                                            \
        if (!(cond)) {                                                              \
            std::cerr << __FILE__ << ":" << __LINE__ << ": CHECK failed: " #cond "\n"; \
            failures++;                                                             \
        }                                                                           \
    } while (0)

int main() {
    using namespace tentabus;
    {
        // TLS options are stored and validated; verification is on by default.
        Client tls("https://node:8443", "k");
        CHECK(tls.tls_settings().ca_file.empty() && !tls.tls_settings().insecure);
        bool threw = false;
        try { tls.set_ca_file(""); } catch (const std::invalid_argument&) { threw = true; }
        CHECK(threw && tls.tls_settings().ca_file.empty());
        tls.set_ca_file("/etc/tentabus/ca.pem");
        tls.set_insecure(true);
        CHECK(tls.tls_settings().ca_file == "/etc/tentabus/ca.pem" && tls.tls_settings().insecure);
        tls.set_insecure(false);
        CHECK(!tls.tls_settings().insecure);
    }
    {
        // Backoff: 429/503 retry honouring Retry-After (1 s default, 30 s cap, 5 tries),
        // 504 only for an idempotent request, never for the rest.
        CHECK(RetryDelayMs(429, "rate_limit_error", 3, 0, false) == 3000);
        CHECK(RetryDelayMs(503, "bus_not_leader", -1, 0, false) == 1000);
        CHECK(RetryDelayMs(503, "", 120, 1, false) == 30000);
        CHECK(RetryDelayMs(503, "", 1, 4, false) == 1000 && RetryDelayMs(503, "", 1, 5, false) == -1);
        CHECK(RetryDelayMs(504, "", -1, 0, false) == -1 && RetryDelayMs(504, "", -1, 0, true) == 1000);
        for (long st : {0L, 200L, 400L, 403L, 404L, 409L, 500L, 502L})
            CHECK(RetryDelayMs(st, "", 1, 0, true) == -1);
        // A partly stored publish is never repeated whole, whatever its status.
        for (long st : {500L, 503L, 429L, 504L}) {
            CHECK(RetryDelayMs(st, "bus_partially_published", 1, 0, false) == -1);
            CHECK(RetryDelayMs(st, "bus_partially_published", 1, 0, true) == -1);
        }
    }
    {
        // The form of earlier releases still answers by the status alone.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wdeprecated-declarations"
        CHECK(RetryDelayMs(503, 1, 0, false) == 1000 && RetryDelayMs(429, 3, 0, false) == 3000);
        CHECK(RetryDelayMs(504, -1, 0, false) == -1 && RetryDelayMs(504, -1, 0, true) == 1000);
        CHECK(RetryDelayMs(500, 1, 0, false) == -1 && RetryDelayMs(503, 1, 5, false) == -1);
#pragma GCC diagnostic pop
    }
    {
        // Which records of a partly stored publish may go again, read from
        // answers a node gave (clients/bus/test/answers).
        struct Case {
            const char* file;
            const char* cause;
            long cause_status;
            std::vector<RecordFate> fates;
        };
        const Case cases[] = {
            {"split.json", "bus_not_leader", 503,
             {RecordFate::Stored, RecordFate::NotStored, RecordFate::Stored}},
            {"uncertain.json", "bus_ack_timeout", 504,
             {RecordFate::Stored, RecordFate::Uncertain, RecordFate::Stored}},
            {"dlq.json", "bus_not_leader", 503,
             {RecordFate::Stored, RecordFate::Diverted, RecordFate::NotStored}},
            {"dedup.json", "rate_limit_error", 429,
             {RecordFate::Stored, RecordFate::Duplicate, RecordFate::NotStored}},
        };
        for (const Case& c : cases) {
            std::ifstream in(std::string("../test/answers/") + c.file, std::ios::binary);
            CHECK(in.good());
            std::string body((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
            Error e = ParseError(500, body);
            CHECK(e.code == "bus_partially_published");
            CHECK(RetryDelayMs(e.http_status, e.code, e.retry_after_s, 0, false) == -1);
            auto p = ParsePartialPublish(e, c.fates.size());
            CHECK(p && p->cause == c.cause && p->cause_status == c.cause_status);
            if (!(p && p->fates == c.fates)) std::cerr << c.file << ": fates differ\n";
            CHECK(p && p->fates == c.fates);
            // States that do not match the records sent: all in doubt.
            auto off = ParsePartialPublish(e, c.fates.size() + 1);
            CHECK(off && off->fates == std::vector<RecordFate>(c.fates.size() + 1, RecordFate::Uncertain));
        }
        // The not stored records of a refusal that passes may go again; the
        // records of a timeout may not.
        CHECK(RetryDelayMs(503, "bus_not_leader", -1, 0, false) == 1000);
        CHECK(RetryDelayMs(504, "bus_ack_timeout", -1, 0, false) == -1);
        // An unreadable body: all in doubt, and nothing to retry by.
        Error html(500, "", "bus_partially_published", "", -1, "<html>");
        auto bad = ParsePartialPublish(html, 2);
        CHECK(bad && bad->fates == std::vector<RecordFate>(2, RecordFate::Uncertain) && bad->cause_status == 0);
        // Any other error is no partial publish.
        Error other(503, "", "bus_not_leader", "", 1, "{\"error\":{\"code\":\"bus_not_leader\"}}");
        CHECK(!ParsePartialPublish(other, 1));
    }
    Record a;
    a.key = "ord-1";
    a.headers.push_back({"source", "erp"});
    a.payload = "{\"id\":1}";
    Record b;
    b.payload = std::string("\0\xff", 2);  // binary payload survives
    CHECK(PublishBody({a, b}) ==
          "{\"key\":\"b3JkLTE=\",\"headers\":{\"source\":\"ZXJw\"},\"payload_b64\":\"eyJpZCI6MX0=\"}\n"
          "{\"payload_b64\":\"AP8=\"}\n");
    bool threw = false;
    try {
        PublishBody({});
    } catch (const std::invalid_argument&) {
        threw = true;
    }
    CHECK(threw);

    Error nested = ParseError(
        403, R"({"error":{"type":"permission_error","message":"no","code":"permission_error"}})");
    CHECK(nested.http_status == 403 && nested.code == "permission_error" && nested.message == "no");
    CHECK(std::string(nested.what()).find("403") != std::string::npos);
    Error flat = ParseError(409, R"({"error":"bus_instance_ambiguous","instances":["a","b"],"message":"pick"})");
    CHECK(flat.code == "bus_instance_ambiguous" && flat.type.empty() && flat.message == "pick");
    Error limited = ParseError(429, R"({"error":{"type":"rate_limit_error","message":"x","code":"rate_limit_exceeded"}})", 3);
    CHECK(limited.retry_after_s == 3 && limited.code == "rate_limit_exceeded");
    Error html = ParseError(502, "<html>bad gateway</html>");
    CHECK(html.http_status == 502 && html.code.empty() && html.body == "<html>bad gateway</html>");

    // Argument errors are typed and nothing crashes on an empty offsets list or
    // an empty group (the C layer rejects them before any request).
    {
        Client ac("http://127.0.0.1:9", "k");
        try {
            ac.commit({"acme", "tentabus-0a1b2c3d", "orders"}, "k:u", {});
            CHECK(false);
        } catch (const Error& e) {
            CHECK(e.code == "client_invalid_argument" && e.http_status == 0);
        }
        try {
            ac.commit({"acme", "tentabus-0a1b2c3d", "orders"}, "", {{0, 1}});
            CHECK(false);
        } catch (const Error& e) {
            CHECK(e.code == "client_invalid_argument" && e.http_status == 0);
        }
    }

    // Transport failures are typed too: nothing listens on port 9.
    Client c("http://127.0.0.1:9", "k");
    c.set_timeout(2);
    try {
        c.consume({"acme", "tentabus-0a1b2c3d", "t1"}, "g", 1, 0);
        CHECK(false);
    } catch (const Error& e) {
        CHECK(e.is_transport() && e.code == "client_transport");
    }

    // Commit mode, URL, body and offsets helper.
    CHECK(ConsumeQuery("g", 0, -1) == "group=g&commit=manual");
    CHECK(ConsumeQuery("k:u.w", 50, 0, CommitMode::Auto) == "group=k%3Au.w&max_records=50&wait_ms=0&commit=auto");
    CHECK(CommitUrl("http://h:1", {"acme", "tentabus-0a1b2c3d", "orders.created"}, "k:u.w x") ==
          "http://h:1/v1/bus/instances/tentabus-0a1b2c3d/topics/orders.created/commit?org_id=acme&group=k%3Au.w%20x");
    CHECK(CommitUrl("http://h:1", {"a b", "", "t1"}, "g") ==
          "http://h:1/v1/bus/topics/t1/commit?org_id=a%20b&group=g");
    CHECK(CommitBody({{0, 42}, {1, 7}}) ==
          R"({"offsets":[{"partition":0,"offset":42},{"partition":1,"offset":7}]})");
    CHECK(CommitBody({{4294967295u, 9007199254740993ULL}}) ==
          R"({"offsets":[{"partition":4294967295,"offset":9007199254740993}]})");
    threw = false;
    try {
        CommitBody({});
    } catch (const std::invalid_argument&) {
        threw = true;
    }
    CHECK(threw);

    auto rec = [](uint32_t p, uint64_t o) {
        ConsumedRecord r;
        r.partition = p;
        r.offset = o;
        return r;
    };
    auto offs = OffsetsFromRecords({rec(2, 10), rec(0, 4), rec(2, 12), rec(1, 5000000000ULL), rec(0, 3)});
    CHECK(offs.size() == 3);
    CHECK(offs[0] == (PartitionOffset{0, 5}) && offs[1] == (PartitionOffset{1, 5000000001ULL}) &&
          offs[2] == (PartitionOffset{2, 13}));
    CHECK(OffsetsFromRecords({}).empty());

    Error paused = ParseError(
        409, R"({"error":{"type":"conflict_error","message":"paused","code":"bus_group_paused"}})");
    CHECK(paused.http_status == 409 && paused.code == "bus_group_paused");
    Error unknown = ParseError(
        504, R"({"error":{"type":"server_error","message":"repeat","code":"bus_forward_outcome_unknown"}})");
    CHECK(unknown.http_status == 504 && unknown.code == "bus_forward_outcome_unknown");
    Error busy = ParseError(
        503, R"({"error":{"type":"x","message":"m","code":"bus_not_leader"}})", 1);
    CHECK(busy.retry_after_s == 1 && busy.code == "bus_not_leader");

    // End to end against a one-shot loopback server: parsed 64-bit result and the
    // raw request bytes, including the declared Content-Length.
    {
        int ls = socket(AF_INET, SOCK_STREAM, 0);
        sockaddr_in a{};
        a.sin_family = AF_INET;
        a.sin_addr.s_addr = inet_addr("127.0.0.1");
        bind(ls, reinterpret_cast<sockaddr*>(&a), sizeof a);
        listen(ls, 1);
        socklen_t len = sizeof a;
        getsockname(ls, reinterpret_cast<sockaddr*>(&a), &len);
        std::string dump = "/tmp/tentabus_cpp_req_" + std::to_string(getpid());
        pid_t pid = fork();
        if (pid == 0) {
            int s = accept(ls, nullptr, nullptr);
            std::string raw;
            char buf[4096];
            ssize_t got;
            while ((got = read(s, buf, sizeof buf)) > 0) {
                raw.append(buf, static_cast<size_t>(got));
                size_t end = raw.find("\r\n\r\n");
                size_t cl = raw.find("Content-Length: ");
                if (end != std::string::npos && cl != std::string::npos &&
                    raw.size() >= end + 4 + std::stoul(raw.substr(cl + 16)))
                    break;
            }
            std::ofstream(dump, std::ios::binary) << raw;
            std::string reply = R"({"committed":[{"partition":0,"offset":9007199254740993}]})";
            std::string resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: " +
                               std::to_string(reply.size()) + "\r\nConnection: close\r\n\r\n" + reply;
            if (write(s, resp.data(), resp.size()) < 0) _exit(1);
            close(s);
            _exit(0);
        }
        close(ls);
        Client lc("http://127.0.0.1:" + std::to_string(ntohs(a.sin_port)), "key");
        lc.set_timeout(10);
        auto done = lc.commit({"acme", "tentabus-0a1b2c3d", "orders"}, "k:u", {{0, 2}});
        CHECK(done.size() == 1 && done[0] == (PartitionOffset{0, 9007199254740993ULL}));
        int status;
        waitpid(pid, &status, 0);
        std::ifstream in(dump, std::ios::binary);
        std::string raw((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
        std::remove(dump.c_str());
        const std::string body = R"({"offsets":[{"partition":0,"offset":2}]})";
        CHECK(raw.rfind("POST /v1/bus/instances/tentabus-0a1b2c3d/topics/orders/commit?org_id=acme&group=k%3Au HTTP/1.1", 0) == 0);
        CHECK(raw.find("Content-Length: " + std::to_string(body.size()) + "\r\n") != std::string::npos);
        CHECK(raw.find("Content-Type: application/json") != std::string::npos);
        CHECK(raw.find("Transfer-Encoding") == std::string::npos);
        CHECK(raw.size() >= body.size() && raw.compare(raw.size() - body.size(), body.size(), body) == 0);
    }

    if (failures) return 1;
    std::cout << "cpp client: all unit tests passed\n";
    return 0;
}
