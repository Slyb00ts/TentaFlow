use std::io::{Read, Write};

use super::{
    ReadVersionedError, ReadVersionedType, RequestBody, WriteVersionedError, WriteVersionedType,
};
use crate::protocol::api_version::ApiVersionRange;
use crate::protocol::messages::{read_versioned_array, write_versioned_array};
use crate::protocol::{
    api_key::ApiKey,
    api_version::ApiVersion,
    error::Error,
    primitives::*,
    traits::{ReadType, WriteType},
};

#[derive(Debug)]
pub struct MetadataRequest {
    /// The topics to fetch metadata for
    ///
    /// Requests data for all topics if None
    pub topics: Option<Vec<MetadataRequestTopic>>,

    /// If this is true, the broker may auto-create topics that we requested
    /// which do not already exist, if it is configured to do so.
    ///
    /// Added in version 4
    pub allow_auto_topic_creation: Option<Boolean>,

    /// Whether to include cluster authorized operations.
    ///
    /// Added in version 8 (TentaFlow patch P7).
    pub include_cluster_authorized_operations: Option<Boolean>,

    /// Whether to include topic authorized operations.
    ///
    /// Added in version 8 (TentaFlow patch P7).
    pub include_topic_authorized_operations: Option<Boolean>,
}

impl RequestBody for MetadataRequest {
    type ResponseBody = MetadataResponse;

    const API_KEY: ApiKey = ApiKey::Metadata;

    /// TentaFlow patch P7: raised from 4 to 8, the last version without flexible encoding, for the authorized
    /// operations of a topic.
    const API_VERSION_RANGE: ApiVersionRange =
        ApiVersionRange::new(ApiVersion(Int16(0)), ApiVersion(Int16(8)));

    const FIRST_TAGGED_FIELD_IN_REQUEST_VERSION: ApiVersion = ApiVersion(Int16(9));
}

impl<W> WriteVersionedType<W> for MetadataRequest
where
    W: Write,
{
    fn write_versioned(
        &self,
        writer: &mut W,
        version: ApiVersion,
    ) -> Result<(), WriteVersionedError> {
        let v = version.0.0;
        assert!(v <= 8);

        if v < 4 && self.allow_auto_topic_creation.is_some() {
            return Err(WriteVersionedError::FieldNotAvailable {
                version,
                field: "allow_auto_topic_creation".to_string(),
            });
        }
        // `false` is the wire default of versions before 8, so only `true` needs the newer version.
        if v < 8 && self.include_cluster_authorized_operations == Some(Boolean(true)) {
            return Err(WriteVersionedError::FieldNotAvailable {
                version,
                field: "include_cluster_authorized_operations".to_string(),
            });
        }
        if v < 8 && self.include_topic_authorized_operations == Some(Boolean(true)) {
            return Err(WriteVersionedError::FieldNotAvailable {
                version,
                field: "include_topic_authorized_operations".to_string(),
            });
        }

        write_versioned_array(writer, version, self.topics.as_deref())?;
        if v >= 4 {
            match self.allow_auto_topic_creation {
                // The default behaviour is to allow topic creation
                None => Boolean(true).write(writer)?,
                Some(b) => b.write(writer)?,
            }
        }
        if v >= 8 {
            self.include_cluster_authorized_operations
                .unwrap_or(Boolean(false))
                .write(writer)?;
            self.include_topic_authorized_operations
                .unwrap_or(Boolean(false))
                .write(writer)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct MetadataRequestTopic {
    /// The topic name
    pub name: String_,
}

impl<W> WriteVersionedType<W> for MetadataRequestTopic
where
    W: Write,
{
    fn write_versioned(
        &self,
        writer: &mut W,
        version: ApiVersion,
    ) -> Result<(), WriteVersionedError> {
        assert!(version.0.0 <= 8);
        Ok(self.name.write(writer)?)
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct MetadataResponse {
    /// The duration in milliseconds for which the request was throttled due to
    /// a quota violation, or zero if the request did not violate any quota.
    ///
    /// Added in version 3
    pub throttle_time_ms: Option<Int32>,

    /// Each broker in the response
    pub brokers: Vec<MetadataResponseBroker>,

    /// The cluster ID that responding broker belongs to.
    ///
    /// Added in version 2
    pub cluster_id: Option<NullableString>,

    /// The ID of the controller broker.
    ///
    /// Added in version 1
    pub controller_id: Option<Int32>,

    /// Each topic in the response
    pub topics: Vec<MetadataResponseTopic>,

    /// Bit field of the operations the client may perform on the cluster, `i32::MIN` when not requested.
    ///
    /// Added in version 8 (TentaFlow patch P7).
    pub cluster_authorized_operations: Option<Int32>,
}

impl<R> ReadVersionedType<R> for MetadataResponse
where
    R: Read,
{
    fn read_versioned(reader: &mut R, version: ApiVersion) -> Result<Self, ReadVersionedError> {
        let v = version.0.0;
        assert!(v <= 8);

        let throttle_time_ms = (v >= 3).then(|| Int32::read(reader)).transpose()?;
        let brokers = read_versioned_array(reader, version)?.unwrap_or_default();
        let cluster_id = (v >= 2).then(|| NullableString::read(reader)).transpose()?;
        let controller_id = (v >= 1).then(|| Int32::read(reader)).transpose()?;
        let topics = read_versioned_array(reader, version)?.unwrap_or_default();
        let cluster_authorized_operations = (v >= 8).then(|| Int32::read(reader)).transpose()?;

        Ok(Self {
            throttle_time_ms,
            brokers,
            topics,
            cluster_id,
            controller_id,
            cluster_authorized_operations,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct MetadataResponseBroker {
    /// The broker ID
    pub node_id: Int32,
    /// The broker hostname
    pub host: String_,
    /// The broker port
    pub port: Int32,
    /// Added in version 1
    pub rack: Option<NullableString>,
}

impl<R> ReadVersionedType<R> for MetadataResponseBroker
where
    R: Read,
{
    fn read_versioned(reader: &mut R, version: ApiVersion) -> Result<Self, ReadVersionedError> {
        let v = version.0.0;
        assert!(v <= 8);

        let node_id = Int32::read(reader)?;
        let host = String_::read(reader)?;
        let port = Int32::read(reader)?;
        let rack = (v >= 1).then(|| NullableString::read(reader)).transpose()?;

        Ok(Self {
            node_id,
            host,
            port,
            rack,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct MetadataResponseTopic {
    /// The topic error if any
    pub error: Option<Error>,
    /// The topic name
    pub name: String_,
    /// True if the topic is internal
    pub is_internal: Option<Boolean>,
    /// Each partition in the topic
    pub partitions: Vec<MetadataResponsePartition>,

    /// Bit field of the operations the client may perform on the topic, `i32::MIN` when not requested.
    ///
    /// Added in version 8 (TentaFlow patch P7).
    pub topic_authorized_operations: Option<Int32>,
}

impl<R> ReadVersionedType<R> for MetadataResponseTopic
where
    R: Read,
{
    fn read_versioned(reader: &mut R, version: ApiVersion) -> Result<Self, ReadVersionedError> {
        let v = version.0.0;
        assert!(v <= 8);

        let error = Error::new(Int16::read(reader)?.0);
        let name = String_::read(reader)?;
        let is_internal = (v >= 1).then(|| Boolean::read(reader)).transpose()?;
        let partitions = read_versioned_array(reader, version)?.unwrap_or_default();
        let topic_authorized_operations = (v >= 8).then(|| Int32::read(reader)).transpose()?;

        Ok(Self {
            error,
            name,
            is_internal,
            partitions,
            topic_authorized_operations,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct MetadataResponsePartition {
    /// The partition error if any
    pub error: Option<Error>,
    /// The partition index
    pub partition_index: Int32,
    /// The ID of the leader broker
    pub leader_id: Int32,
    /// The leader epoch of this partition
    ///
    /// Added in version 7 (TentaFlow patch P7).
    pub leader_epoch: Option<Int32>,
    /// The set of all nodes that host this partition
    pub replica_nodes: Array<Int32>,
    /// The set of all nodes that are in sync with the leader for this partition
    pub isr_nodes: Array<Int32>,
    /// The set of offline replicas of this partition
    ///
    /// Added in version 5 (TentaFlow patch P7).
    pub offline_replicas: Option<Array<Int32>>,
}

impl<R> ReadVersionedType<R> for MetadataResponsePartition
where
    R: Read,
{
    fn read_versioned(reader: &mut R, version: ApiVersion) -> Result<Self, ReadVersionedError> {
        let v = version.0.0;
        assert!(v <= 8);

        Ok(Self {
            error: Error::new(Int16::read(reader)?.0),
            partition_index: Int32::read(reader)?,
            leader_id: Int32::read(reader)?,
            leader_epoch: (v >= 7).then(|| Int32::read(reader)).transpose()?,
            replica_nodes: Array::read(reader)?,
            isr_nodes: Array::read(reader)?,
            offline_replicas: (v >= 5).then(|| Array::read(reader)).transpose()?,
        })
    }
}

// TentaFlow patch P7 tests.
#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn request(include_topic_ops: Option<bool>) -> MetadataRequest {
        MetadataRequest {
            topics: Some(vec![MetadataRequestTopic {
                name: String_("orders".to_owned()),
            }]),
            allow_auto_topic_creation: Some(Boolean(false)),
            include_cluster_authorized_operations: None,
            include_topic_authorized_operations: include_topic_ops.map(Boolean),
        }
    }

    fn encode(request: &MetadataRequest, version: i16) -> Result<Vec<u8>, WriteVersionedError> {
        let mut wire = vec![];
        request.write_versioned(&mut wire, ApiVersion(Int16(version)))?;
        Ok(wire)
    }

    #[test]
    fn request_v8_carries_both_authorized_operation_flags() {
        // array length (4) + name length (2) + "orders" (6) + auto creation flag + cluster flag + topic flag
        let wire = encode(&request(Some(true)), 8).unwrap();
        assert_eq!(wire.len(), 4 + 2 + 6 + 3);
        assert_eq!(&wire[12..], &[0, 0, 1]);

        let wire = encode(&request(None), 8).unwrap();
        assert_eq!(&wire[12..], &[0, 0, 0]);
    }

    #[test]
    fn request_v4_has_no_authorized_operation_flags() {
        let wire = encode(&request(Some(false)), 4).unwrap();
        assert_eq!(wire.len(), 4 + 2 + 6 + 1);

        let err = encode(&request(Some(true)), 4).unwrap_err();
        assert!(matches!(err, WriteVersionedError::FieldNotAvailable { .. }));
    }

    #[test]
    fn request_version_range_reaches_v8() {
        assert_eq!(
            MetadataRequest::API_VERSION_RANGE.max(),
            ApiVersion(Int16(8))
        );
    }

    fn response_v8_bytes(topic_ops: i32, cluster_ops: i32) -> Vec<u8> {
        let mut b = vec![];
        Int32(0).write(&mut b).unwrap(); // throttle_time_ms
        Int32(1).write(&mut b).unwrap(); // brokers
        Int32(1).write(&mut b).unwrap(); // node_id
        String_("::1".to_owned()).write(&mut b).unwrap(); // host
        Int32(9092).write(&mut b).unwrap(); // port
        NullableString(None).write(&mut b).unwrap(); // rack
        NullableString(Some("cluster".to_owned()))
            .write(&mut b)
            .unwrap(); // cluster_id
        Int32(1).write(&mut b).unwrap(); // controller_id
        Int32(1).write(&mut b).unwrap(); // topics
        Int16(0).write(&mut b).unwrap(); // error
        String_("orders".to_owned()).write(&mut b).unwrap(); // name
        Boolean(false).write(&mut b).unwrap(); // is_internal
        Int32(1).write(&mut b).unwrap(); // partitions
        Int16(0).write(&mut b).unwrap(); // error
        Int32(0).write(&mut b).unwrap(); // partition_index
        Int32(1).write(&mut b).unwrap(); // leader_id
        Int32(5).write(&mut b).unwrap(); // leader_epoch (v7)
        Array(Some(vec![Int32(1)])).write(&mut b).unwrap(); // replicas
        Array(Some(vec![Int32(1)])).write(&mut b).unwrap(); // isr
        Array(Some(Vec::<Int32>::new())).write(&mut b).unwrap(); // offline_replicas (v5)
        Int32(topic_ops).write(&mut b).unwrap(); // topic_authorized_operations (v8)
        Int32(cluster_ops).write(&mut b).unwrap(); // cluster_authorized_operations (v8)
        b
    }

    #[test]
    fn response_v8_reads_authorized_operations_and_the_new_partition_fields() {
        // WRITE (4) and DESCRIBE (8) are allowed: bits 4 and 8
        let topic_ops = (1 << 4) | (1 << 8);
        let bytes = response_v8_bytes(topic_ops, i32::MIN);
        let mut cursor = Cursor::new(bytes.as_slice());

        let response = MetadataResponse::read_versioned(&mut cursor, ApiVersion(Int16(8))).unwrap();

        assert_eq!(
            cursor.position() as usize,
            bytes.len(),
            "all bytes consumed"
        );
        assert_eq!(response.brokers[0].host.0, "::1");
        assert_eq!(
            response.cluster_authorized_operations,
            Some(Int32(i32::MIN))
        );
        let topic = &response.topics[0];
        assert_eq!(topic.name.0, "orders");
        assert_eq!(topic.topic_authorized_operations, Some(Int32(topic_ops)));
        let partition = &topic.partitions[0];
        assert_eq!(partition.leader_id, Int32(1));
        assert_eq!(partition.leader_epoch, Some(Int32(5)));
        assert_eq!(partition.offline_replicas, Some(Array(Some(vec![]))));
    }

    #[test]
    fn response_v4_has_no_authorized_operations() {
        let mut b = vec![];
        Int32(0).write(&mut b).unwrap(); // throttle_time_ms
        Int32(0).write(&mut b).unwrap(); // brokers
        NullableString(None).write(&mut b).unwrap(); // cluster_id
        Int32(-1).write(&mut b).unwrap(); // controller_id
        Int32(1).write(&mut b).unwrap(); // topics
        Int16(0).write(&mut b).unwrap(); // error
        String_("orders".to_owned()).write(&mut b).unwrap();
        Boolean(false).write(&mut b).unwrap();
        Int32(0).write(&mut b).unwrap(); // partitions

        let mut cursor = Cursor::new(b.as_slice());
        let response = MetadataResponse::read_versioned(&mut cursor, ApiVersion(Int16(4))).unwrap();

        assert_eq!(cursor.position() as usize, b.len());
        assert_eq!(response.cluster_authorized_operations, None);
        assert_eq!(response.topics[0].topic_authorized_operations, None);
    }
}
