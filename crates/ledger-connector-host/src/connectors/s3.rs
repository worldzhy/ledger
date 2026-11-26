//! S3 connector (ADR-011, ADR-015).
//!
//! Each Parquet object under the configured prefix is one resource; discovery
//! reads only the Parquet footer so cataloguing does not download data.
//! Extraction downloads exactly that object and rewrites its Arrow batches
//! through the canonical sink.

use std::io::Cursor;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{SecondsFormat, Utc};
use ledger_batch::{columns_from_arrow, BatchSink};
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_core::{
    sha256_hex, Catalog, ColumnSchema, Connection, ConnectionKind, Resource, ResourceKind,
    WriteMode,
};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::errors::ParquetError;
use parquet::file::metadata::ParquetMetaDataReader;
use parquet::file::reader::{ChunkReader, Length};
use serde::Deserialize;

use crate::connector::{
    Connector, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink, ReadOutcome, ResolvedAuth,
};

/// Objects larger than this are rejected instead of buffered whole.
const MAX_OBJECT_BYTES: i64 = 512 * 1024 * 1024;
/// A footer larger than this is treated as a corrupt file.
const MAX_FOOTER_BYTES: usize = 64 * 1024 * 1024;

/// S3 object connector.
pub struct S3;

#[async_trait]
impl Connector for S3 {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::S3
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        require_read_only(connection)?;
        let credentials = Credentials::parse(auth)?;
        let location = Location::parse(&connection.endpoint)?;
        let client = credentials.client()?;

        let mut resources = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut request = client
                .list_objects_v2()
                .bucket(&location.bucket)
                .prefix(&location.prefix);
            if let Some(token) = token.as_deref() {
                request = request.continuation_token(token);
            }
            let page = request
                .send()
                .await
                .map_err(|error| sdk_error("list objects", error))?;
            for object in page.contents() {
                let Some(key) = object.key() else {
                    continue;
                };
                if !key.to_ascii_lowercase().ends_with(".parquet") {
                    continue;
                }
                let size = object.size().unwrap_or(0);
                // A Parquet file needs at least the two four-byte trailers.
                if size < 12 {
                    continue;
                }
                let schema = schema_of_object(&client, &location.bucket, key, size).await?;
                resources.push(Resource {
                    resource: location.object(key),
                    kind: ResourceKind::ObjectPrefix,
                    write_mode: WriteMode::Replace,
                    schema: Some(schema),
                    primary_key: Vec::new(),
                });
            }
            if page.is_truncated() != Some(true) {
                break;
            }
            token = page.next_continuation_token().map(ToString::to_string);
            if token.is_none() {
                return Err(ConnectorError::new(
                    ErrorCode::Internal,
                    "the list response was truncated without a continuation token",
                ));
            }
        }

        let fingerprint = sha256_hex(&serde_json::to_vec(&resources).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("catalog encoding failed: {error}"),
            )
        })?);
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources,
            discovered_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            fingerprint,
        })
    }

    async fn read(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ReadOutcome, ConnectorError> {
        require_read_only(request.connection)?;
        let credentials = Credentials::parse(auth)?;
        let location = Location::parse(&request.connection.endpoint)?;
        let key = location.key_of(request.resource)?;
        let client = credentials.client()?;

        let output = client
            .get_object()
            .bucket(&location.bucket)
            .key(key)
            .send()
            .await
            .map_err(|error| sdk_error("download object", error))?;
        if output
            .content_length()
            .is_some_and(|length| length > MAX_OBJECT_BYTES)
        {
            return Err(ConnectorError::new(
                ErrorCode::TooLarge,
                format!("object `{key}` exceeds the {MAX_OBJECT_BYTES} byte extraction limit"),
            ));
        }
        let body = output
            .body
            .collect()
            .await
            .map_err(|error| {
                ConnectorError::new(
                    ErrorCode::Unreachable,
                    format!("object body could not be read: {error}"),
                )
            })?
            .into_bytes();

        let builder = ParquetRecordBatchReaderBuilder::try_new(body)
            .map_err(|error| object_error(key, error))?;
        let actual = columns_from_arrow(builder.schema()).map_err(|error| {
            ConnectorError::new(error.code(), format!("object `{key}`: {error}"))
        })?;
        if actual != request.schema {
            return Err(ConnectorError::new(
                ErrorCode::SchemaMismatch,
                format!("object `{key}` no longer matches the catalogued schema"),
            ));
        }
        let reader = builder.build().map_err(|error| object_error(key, error))?;
        for batch in reader {
            let batch = batch.map_err(|error| object_error(key, error))?;
            sink.write(&batch)
                .map_err(|error| ConnectorError::new(error.code(), error.to_string()))?;
        }
        Ok(ReadOutcome::default())
    }

    async fn query(
        &self,
        _request: &QueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "object storage does not support SQL queries",
        ))
    }
}

/// Static credentials and environment overrides stored as one JSON value.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credentials {
    #[serde(alias = "access_key_id")]
    access_key_id: String,
    #[serde(alias = "secret_access_key")]
    secret_access_key: String,
    #[serde(default, alias = "session_token")]
    session_token: Option<String>,
    #[serde(default)]
    region: Option<String>,
    /// Custom S3-compatible endpoint (MinIO and friends).
    #[serde(default)]
    endpoint: Option<String>,
}

impl Credentials {
    fn parse(auth: &ResolvedAuth) -> Result<Self, ConnectorError> {
        let material = auth.material.trim();
        if material.is_empty() {
            return Err(ConnectorError::new(
                ErrorCode::Unauthorized,
                "S3 connections require static credentials",
            ));
        }
        let credentials: Self = serde_json::from_str(material).map_err(|_| {
            ConnectorError::new(
                ErrorCode::Unauthorized,
                "S3 credentials must be JSON with accessKeyId and secretAccessKey",
            )
        })?;
        if credentials.access_key_id.trim().is_empty()
            || credentials.secret_access_key.trim().is_empty()
        {
            return Err(ConnectorError::new(
                ErrorCode::Unauthorized,
                "S3 credentials are incomplete",
            ));
        }
        Ok(credentials)
    }

    fn client(&self) -> Result<aws_sdk_s3::Client, ConnectorError> {
        let region = self
            .region
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| String::from("us-east-1"));
        let credentials = aws_sdk_s3::config::Credentials::new(
            self.access_key_id.clone(),
            self.secret_access_key.clone(),
            self.session_token.clone(),
            None,
            "ledger-static",
        );
        let mut builder = aws_sdk_s3::Config::builder()
            .behavior_version_latest()
            .region(aws_sdk_s3::config::Region::new(region))
            .credentials_provider(credentials)
            // The SDK retries throttling and transient 5xx responses.
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::standard().with_max_attempts(3));
        if let Some(endpoint) = self
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            builder = builder.endpoint_url(endpoint).force_path_style(true);
        }
        Ok(aws_sdk_s3::Client::from_conf(builder.build()))
    }
}

/// Bucket and prefix parsed from `s3://bucket[/prefix]`.
struct Location {
    bucket: String,
    prefix: String,
}

impl Location {
    fn parse(endpoint: &str) -> Result<Self, ConnectorError> {
        let rest = endpoint
            .trim()
            .strip_prefix("s3://")
            .ok_or_else(|| invalid("the connection endpoint must look like s3://bucket/prefix"))?;
        let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
        if bucket.is_empty() {
            return Err(invalid("the connection endpoint names no bucket"));
        }
        let prefix = prefix.trim_start_matches('/');
        let prefix = if prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", prefix.trim_end_matches('/'))
        };
        Ok(Self {
            bucket: bucket.to_string(),
            prefix,
        })
    }

    fn object(&self, key: &str) -> String {
        format!("s3://{}/{key}", self.bucket)
    }

    /// Returns the key of a catalogued object, rejecting anything outside this
    /// connection's bucket and prefix.
    fn key_of<'a>(&self, resource: &'a str) -> Result<&'a str, ConnectorError> {
        let rest = resource
            .strip_prefix("s3://")
            .ok_or_else(|| invalid("the resource must look like s3://bucket/key"))?;
        let (bucket, key) = rest
            .split_once('/')
            .ok_or_else(|| invalid("the resource names no object"))?;
        if bucket != self.bucket {
            return Err(invalid("the resource belongs to another bucket"));
        }
        if key.is_empty() || !key.starts_with(&self.prefix) {
            return Err(invalid(
                "the resource is outside the connection's configured prefix",
            ));
        }
        Ok(key)
    }
}

/// Reads the schema of one Parquet object through two ranged requests.
async fn schema_of_object(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    key: &str,
    size: i64,
) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let tail = range(client, bucket, key, size - 8, size - 1).await?;
    let tail: [u8; 8] = tail
        .as_ref()
        .try_into()
        .map_err(|_| invalid("the object footer is shorter than the Parquet trailer"))?;
    let footer_len = ParquetMetaDataReader::decode_footer_tail(&tail)
        .map_err(|error| object_error(key, error))?
        .metadata_length();
    if footer_len > MAX_FOOTER_BYTES {
        return Err(ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            format!("object `{key}` has a {footer_len} byte footer"),
        ));
    }
    let start = size
        .checked_sub(8 + footer_len as i64)
        .filter(|start| *start >= 0)
        .ok_or_else(|| invalid(format!("object `{key}` has a truncated footer")))?;
    // The Parquet reader re-reads the trailer, so the buffered tail includes
    // both the footer metadata and the final eight bytes.
    let metadata = range(client, bucket, key, start, size - 1).await?;

    let reader = TailReader {
        data: metadata,
        base: start as u64,
        total: size as u64,
    };
    let builder = ParquetRecordBatchReaderBuilder::try_new(reader)
        .map_err(|error| object_error(key, error))?;
    let columns = columns_from_arrow(builder.schema())
        .map_err(|error| ConnectorError::new(error.code(), format!("object `{key}`: {error}")))?;
    Ok(columns)
}

async fn range(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    key: &str,
    start: i64,
    end: i64,
) -> Result<Bytes, ConnectorError> {
    let output = client
        .get_object()
        .bucket(bucket)
        .key(key)
        .range(format!("bytes={start}-{end}"))
        .send()
        .await
        .map_err(|error| sdk_error("read object range", error))?;
    Ok(output
        .body
        .collect()
        .await
        .map_err(|error| {
            ConnectorError::new(
                ErrorCode::Unreachable,
                format!("object range could not be read: {error}"),
            )
        })?
        .into_bytes())
}

/// Serves the already-fetched Parquet footer to the Parquet reader.
struct TailReader {
    data: Bytes,
    base: u64,
    total: u64,
}

impl TailReader {
    fn slice(&self, start: u64, length: usize) -> Result<Bytes, ParquetError> {
        let offset = start
            .checked_sub(self.base)
            .ok_or_else(|| ParquetError::EOF(format!("offset {start} precedes the footer")))?;
        let end = offset
            .checked_add(length as u64)
            .filter(|end| *end <= self.data.len() as u64)
            .ok_or_else(|| ParquetError::EOF(format!("range at {start} exceeds the footer")))?;
        Ok(self.data.slice(offset as usize..end as usize))
    }
}

impl Length for TailReader {
    fn len(&self) -> u64 {
        self.total
    }
}

impl ChunkReader for TailReader {
    type T = Cursor<Bytes>;

    fn get_read(&self, start: u64) -> Result<Self::T, ParquetError> {
        let remaining = self
            .total
            .checked_sub(start)
            .ok_or_else(|| ParquetError::EOF(format!("offset {start} is past the file end")))?;
        let remaining = usize::try_from(remaining)
            .map_err(|_| ParquetError::EOF(String::from("offset range is too large")))?;
        Ok(Cursor::new(self.slice(start, remaining)?))
    }

    fn get_bytes(&self, start: u64, length: usize) -> Result<Bytes, ParquetError> {
        self.slice(start, length)
    }
}

fn object_error(key: &str, error: impl std::fmt::Display) -> ConnectorError {
    ConnectorError::new(
        ErrorCode::UnsupportedFormat,
        format!("object `{key}` is not canonical Parquet: {error}"),
    )
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

fn require_read_only(connection: &Connection) -> Result<(), ConnectorError> {
    if connection.read_only {
        Ok(())
    } else {
        Err(invalid("only read-only connections are supported"))
    }
}

/// Maps an SDK failure onto the shared vocabulary without echoing credentials.
fn sdk_error<E, R>(action: &str, error: aws_sdk_s3::error::SdkError<E, R>) -> ConnectorError
where
    E: aws_sdk_s3::error::ProvideErrorMetadata + std::fmt::Debug,
    R: std::fmt::Debug,
{
    use aws_sdk_s3::error::SdkError;
    match &error {
        SdkError::ServiceError(service) => {
            let code = service.err().code().unwrap_or("unknown");
            let message = service.err().message().unwrap_or("no message");
            let mapped = match code {
                "AccessDenied"
                | "InvalidAccessKeyId"
                | "SignatureDoesNotMatch"
                | "ExpiredToken"
                | "InvalidToken"
                | "AccountProblem" => ErrorCode::Unauthorized,
                "NoSuchBucket" | "NoSuchKey" | "NotFound" => ErrorCode::ResourceNotFound,
                "SlowDown" | "Throttling" | "RequestTimeout" | "InternalError"
                | "ServiceUnavailable" => ErrorCode::Unreachable,
                "InvalidRange" | "PreconditionFailed" => ErrorCode::InputChanged,
                "InvalidObjectState" | "InvalidArgument" | "InvalidRequest" => {
                    ErrorCode::InvalidRequest
                }
                _ => ErrorCode::Internal,
            };
            ConnectorError::new(mapped, format!("{action} failed: {code}: {message}"))
        }
        SdkError::TimeoutError(_) => {
            ConnectorError::new(ErrorCode::Timeout, format!("{action} timed out"))
        }
        SdkError::DispatchFailure(_) | SdkError::ResponseError(_) => ConnectorError::new(
            ErrorCode::Unreachable,
            format!("{action} could not reach the endpoint"),
        ),
        _ => ConnectorError::new(ErrorCode::Internal, format!("{action} failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Location, TailReader};
    use bytes::Bytes;
    use parquet::file::reader::{ChunkReader, Length};

    #[test]
    fn endpoint_splits_into_bucket_and_prefix() {
        let location = Location::parse("s3://demo/exports/").expect("location");
        assert_eq!(location.bucket, "demo");
        assert_eq!(location.prefix, "exports/");
        assert_eq!(
            location.object("exports/a.parquet"),
            "s3://demo/exports/a.parquet"
        );

        let bare = Location::parse("s3://demo").expect("bare bucket");
        assert_eq!(bare.prefix, "");
    }

    #[test]
    fn resources_outside_the_bucket_or_prefix_are_rejected() {
        let location = Location::parse("s3://demo/exports/").expect("location");
        assert!(location.key_of("s3://demo/exports/a.parquet").is_ok());
        assert!(location.key_of("s3://other/exports/a.parquet").is_err());
        assert!(location.key_of("s3://demo/private/a.parquet").is_err());
        assert!(location.key_of("s3://demo/exports").is_err());
    }

    #[test]
    fn tail_reader_serves_only_the_buffered_footer() {
        let reader = TailReader {
            data: Bytes::from_static(b"abcdef"),
            base: 94,
            total: 100,
        };
        assert_eq!(reader.len(), 100);
        assert_eq!(reader.get_bytes(96, 3).expect("range").as_ref(), b"cde");
        assert!(reader.get_bytes(90, 1).is_err());
        assert!(reader.get_bytes(99, 2).is_err());
    }
}
