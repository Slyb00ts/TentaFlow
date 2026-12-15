//! K0.1/K0.2 spike: PUT/GET on a flat directory without metadata, used to
//! measure the raw data path (TLS + s3s + write pipeline + pread stream).
//! Object file = `flat/<bucket>/<hex(key)>`. Replaced by the engine in S3-1.

use std::path::PathBuf;
use std::sync::Arc;

use s3s::dto::*;
use s3s::{s3_error, S3Request, S3Response, S3Result, S3};

use crate::store::io::{write_body, ReadStream, Segment};
use crate::store::volume::Volume;

pub struct FlatS3 {
    vol: Arc<Volume>,
}

impl FlatS3 {
    pub fn new(vol: Arc<Volume>) -> Self {
        Self { vol }
    }

    fn bucket_dir(&self, b: &str) -> PathBuf {
        self.vol.root().join("flat").join(b)
    }

    fn obj(&self, b: &str, k: &str) -> PathBuf {
        self.bucket_dir(b).join(hex::encode(k))
    }
}

fn io_err(e: impl std::fmt::Display) -> s3s::S3Error {
    s3s::S3Error::with_message(s3s::S3ErrorCode::InternalError, e.to_string())
}

#[async_trait::async_trait]
impl S3 for FlatS3 {
    async fn create_bucket(
        &self,
        req: S3Request<CreateBucketInput>,
    ) -> S3Result<S3Response<CreateBucketOutput>> {
        std::fs::create_dir_all(self.bucket_dir(&req.input.bucket)).map_err(io_err)?;
        Ok(S3Response::new(CreateBucketOutput::default()))
    }

    async fn head_bucket(
        &self,
        req: S3Request<HeadBucketInput>,
    ) -> S3Result<S3Response<HeadBucketOutput>> {
        if !self.bucket_dir(&req.input.bucket).is_dir() {
            return Err(s3_error!(NoSuchBucket));
        }
        Ok(S3Response::new(HeadBucketOutput::default()))
    }

    async fn get_bucket_location(
        &self,
        _req: S3Request<GetBucketLocationInput>,
    ) -> S3Result<S3Response<GetBucketLocationOutput>> {
        Ok(S3Response::new(GetBucketLocationOutput::default()))
    }

    async fn put_object(
        &self,
        req: S3Request<PutObjectInput>,
    ) -> S3Result<S3Response<PutObjectOutput>> {
        let input = req.input;
        let body = input.body.ok_or_else(|| s3_error!(IncompleteBody))?;
        let (tmp, file) = self.vol.create_tmp().map_err(io_err)?;
        let res = write_body(
            Box::pin(body),
            file,
            None,
            None,
            input.content_length.map(|l| l as u64),
            self.vol.strict(),
        )
        .await;
        let out = match res {
            Ok(o) => o,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(io_err(e));
            }
        };
        let dest = self.obj(&input.bucket, &input.key);
        self.vol.place_file(&tmp, &dest).await.map_err(io_err)?;
        Ok(S3Response::new(PutObjectOutput {
            e_tag: Some(ETag::Strong(hex::encode(out.md5))),
            ..Default::default()
        }))
    }

    async fn get_object(
        &self,
        req: S3Request<GetObjectInput>,
    ) -> S3Result<S3Response<GetObjectOutput>> {
        let path = self.obj(&req.input.bucket, &req.input.key);
        let md = std::fs::metadata(&path).map_err(|_| s3_error!(NoSuchKey))?;
        let len = md.len();
        let (start, end) = match &req.input.range {
            Some(r) => {
                let rg = r.check(len).map_err(|_| s3_error!(InvalidRange))?;
                (rg.start, rg.end)
            }
            None => (0, len),
        };
        let stream = ReadStream::new(vec![Segment { path, len }], start, end);
        Ok(S3Response::new(GetObjectOutput {
            body: Some(StreamingBlob::wrap(stream)),
            content_length: Some((end - start) as i64),
            last_modified: md.modified().ok().map(Timestamp::from),
            e_tag: Some(ETag::Strong(format!("{len:x}"))),
            content_range: req
                .input
                .range
                .as_ref()
                .map(|_| format!("bytes {start}-{}/{len}", end.saturating_sub(1))),
            ..Default::default()
        }))
    }

    async fn head_object(
        &self,
        req: S3Request<HeadObjectInput>,
    ) -> S3Result<S3Response<HeadObjectOutput>> {
        let path = self.obj(&req.input.bucket, &req.input.key);
        let md = std::fs::metadata(&path).map_err(|_| s3_error!(NoSuchKey))?;
        Ok(S3Response::new(HeadObjectOutput {
            content_length: Some(md.len() as i64),
            last_modified: md.modified().ok().map(Timestamp::from),
            e_tag: Some(ETag::Strong(format!("{:x}", md.len()))),
            ..Default::default()
        }))
    }

    async fn delete_object(
        &self,
        req: S3Request<DeleteObjectInput>,
    ) -> S3Result<S3Response<DeleteObjectOutput>> {
        let _ = std::fs::remove_file(self.obj(&req.input.bucket, &req.input.key));
        Ok(S3Response::new(DeleteObjectOutput::default()))
    }

    async fn delete_objects(
        &self,
        req: S3Request<DeleteObjectsInput>,
    ) -> S3Result<S3Response<DeleteObjectsOutput>> {
        let mut deleted = Vec::new();
        for o in req.input.delete.objects {
            let _ = std::fs::remove_file(self.obj(&req.input.bucket, &o.key));
            deleted.push(DeletedObject {
                key: Some(o.key),
                ..Default::default()
            });
        }
        Ok(S3Response::new(DeleteObjectsOutput {
            deleted: Some(deleted),
            ..Default::default()
        }))
    }

    async fn list_objects_v2(
        &self,
        req: S3Request<ListObjectsV2Input>,
    ) -> S3Result<S3Response<ListObjectsV2Output>> {
        let dir = self.bucket_dir(&req.input.bucket);
        let prefix = req.input.prefix.clone().unwrap_or_default();
        let mut contents = Vec::new();
        for e in std::fs::read_dir(&dir)
            .map_err(|_| s3_error!(NoSuchBucket))?
            .flatten()
        {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(raw) = hex::decode(&name) else {
                continue;
            };
            let Ok(key) = String::from_utf8(raw) else {
                continue;
            };
            if !key.starts_with(&prefix) {
                continue;
            }
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            contents.push(Object {
                key: Some(key),
                size: Some(size as i64),
                ..Default::default()
            });
        }
        contents.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(S3Response::new(ListObjectsV2Output {
            name: Some(req.input.bucket),
            key_count: Some(contents.len() as i32),
            contents: Some(contents),
            is_truncated: Some(false),
            ..Default::default()
        }))
    }
}
