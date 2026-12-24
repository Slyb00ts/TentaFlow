// =============================================================================
// File: jobs.rs - our own jobs for Spark: the rows of a file into a table.
//
//       Spark runs only what this program wrote out (`append.py`), in a
//       container that ends with the job. Its key reaches every table, so it
//       is never given anything a person wrote. The file comes into a
//       directory of the job beside the database of the list (`incoming/`),
//       which only the container of the job sees, and goes with the job.
// =============================================================================

use std::collections::BTreeMap;

use crate::trouble::Trouble;

/// The program of the job, written beside the settings of Spark.
pub const SCRIPT: &str = include_str!("../../tentaflow-containers/tools/docker/tables/append.py");
/// Where the container of a job sees the directories of the jobs.
pub const INSIDE: &str = "/in";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Csv,
    Parquet,
}

impl Format {
    pub fn parse(text: &str) -> Option<Self> {
        let _ = text;
        None
    }

    pub fn as_str(self) -> &'static str {
        ""
    }
}

/// The rows of one file into one table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Append {
    pub schema: String,
    pub table: String,
    pub format: Format,
    /// The first line of a CSV file names the columns.
    pub header: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Appended {
    pub added: u64,
    /// The rows of the table after them, as Spark reads it.
    pub rows: u64,
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Done(Appended),
    /// The file does not fit the table; nothing was written.
    Refused {
        code: String,
        params: BTreeMap<String, String>,
    },
    Failed(Trouble),
}

impl Append {
    /// The name of the file in the directory of the job.
    pub fn file_name(&self) -> String {
        String::new()
    }

    /// What `spark-submit` is given; `id` names the directory of the job.
    pub fn args(&self, id: &str) -> Vec<String> {
        let _ = id;
        Vec::new()
    }
}

/// How the job ended, from what it said and the exit code of its container.
pub fn ended(code: i64, out: &str, err: &str) -> Ended {
    let _ = (code, out, err);
    Ended::Failed(Trouble::new("failed", ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn badania(format: Format, header: bool) -> Append {
        Append {
            schema: "onkologia".into(),
            table: "badania".into(),
            format,
            header,
        }
    }

    #[test]
    fn the_job_is_told_the_table_the_file_and_how_to_read_it() {
        assert_eq!(Format::parse("csv"), Some(Format::Csv));
        assert_eq!(Format::parse("PARQUET"), Some(Format::Parquet));
        assert_eq!(Format::parse("xlsx"), None);
        let job = badania(Format::Csv, true);
        assert_eq!(job.file_name(), "source.csv");
        assert_eq!(
            job.args("j1"),
            [
                "--conf",
                "spark.local.dir=/in/j1/work",
                "/etc/spark/append.py",
                "--schema",
                "onkologia",
                "--table",
                "badania",
                "--file",
                "/in/j1/source.csv",
                "--format",
                "csv",
                "--header",
                "yes",
            ]
        );
        let job = badania(Format::Parquet, false);
        assert_eq!(job.args("j2")[8], "/in/j2/source.parquet");
        assert_eq!(job.args("j2")[12], "no");
    }

    fn failed(code: i64, err: &str) -> &'static str {
        match ended(code, "", err) {
            Ended::Failed(t) => t.code,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_last_line_of_the_job_says_how_it_ended() {
        let out = "Python says hello\nTABLES-JOB {\"added\": 12052, \"rows\": 48210}\n";
        let done = Appended {
            added: 12052,
            rows: 48210,
        };
        assert_eq!(ended(0, out, "INFO lots"), Ended::Done(done));

        let out = "TABLES-JOB {\"refused\": \"extra_column\", \"column\": \"lekarz_id\"}\n";
        let params = BTreeMap::from([("column".to_string(), "lekarz_id".to_string())]);
        assert_eq!(
            ended(3, out, ""),
            Ended::Refused {
                code: "extra_column".into(),
                params
            }
        );
    }

    #[test]
    fn a_job_that_failed_says_why_in_a_code() {
        let quota = "software.amazon.awssdk.services.s3.model.S3Exception: \
                     The bucket is full (Service: S3, Status Code: 403) QuotaExceeded";
        assert_eq!(failed(1, quota), "not_written");
        assert_eq!(failed(137, ""), "memory");
        assert_eq!(
            failed(1, "java.lang.OutOfMemoryError: Java heap space"),
            "memory"
        );
        let gone =
            "[TABLE_OR_VIEW_NOT_FOUND] The table or view `onkologia`.`badania` cannot be found.";
        assert_eq!(failed(1, gone), "no_table");
        let store =
            "Unable to execute HTTP request: Connect to tentaflow:9000 failed: Connection refused";
        assert_eq!(failed(1, store), "broken");

        let long = format!("{}the end", "x".repeat(5000));
        let Ended::Failed(t) = ended(1, "", &long) else {
            panic!("not a failure");
        };
        assert_eq!(t.code, "failed");
        assert!(t.detail.ends_with("the end"));
        assert!(t.detail.len() <= 2000, "{}", t.detail.len());
    }

    #[test]
    fn a_file_spark_cannot_read_is_refused_and_not_a_failure() {
        for err in [
            "[MALFORMED_RECORD_IN_PARSING.WITHOUT_SUGGESTION] Malformed records are detected",
            "[CANNOT_READ_FILE_FOOTER] Could not read footer for file: /in/j1/source.parquet",
            "java.lang.RuntimeException: /in/j1/source.parquet is not a Parquet file",
        ] {
            assert_eq!(
                ended(1, "", err),
                Ended::Refused {
                    code: "bad_file".into(),
                    params: BTreeMap::new()
                },
                "{err}"
            );
        }
    }
}
