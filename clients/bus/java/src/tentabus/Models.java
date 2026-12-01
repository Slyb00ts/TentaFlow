package tentabus;

import java.util.List;

/** Value types of the TentaBus client. Byte fields are raw bytes (base64 is the wire form only). */
public final class Models {
    private Models() {}

    /** Where a call goes; instanceId null/empty selects the deprecated path without an instance. */
    public record Target(String orgId, String instanceId, String topic) {}

    public record Header(String name, byte[] value) {}

    /** One record to publish; key may be null. */
    public record BusRecord(byte[] key, List<Header> headers, byte[] payload) {
        public BusRecord(byte[] key, byte[] payload) {
            this(key, List.of(), payload);
        }
    }

    public record PublishResult(long published, long schemaRejected, long schemaDropped,
                                String correlationId) {}

    public record ConsumedRecord(String topic, int partition, long offset, long timestampMs,
                                 byte[] key, List<Header> headers, byte[] payload, long schemaId) {}

    /** Whether a read commits what it returns: AUTO (server commits before replying, at-most-once)
     *  or MANUAL (nothing committed until {@code commit}, at-least-once). */
    public enum CommitMode {
        MANUAL("manual"), AUTO("auto");

        private final String wire;

        CommitMode(String wire) {
            this.wire = wire;
        }

        public String wire() {
            return wire;
        }
    }

    /** One partition's offset: the NEXT offset to read (last processed + 1). */
    public record PartitionOffset(int partition, long offset) {}

    public record RecordSchema(String subject, String schemaType, long version, long schemaId,
                               boolean derived, String schema) {}

    public record RegisterResult(int httpStatus, String subject, long version, long schemaRefId,
                                 boolean deduplicated) {}

    public record SchemaVersion(String subject, long version, long schemaRefId, String contentHash,
                                long createdAtMs, String schemaText) {}
}
