#!/usr/bin/env bash
# Spark 4.1 job runner of G3 (apache/spark image). Usage: spark.sh <s3fileio|s3a|vended> <step>
#   s3fileio: Iceberg REST catalog (Lakekeeper) + Iceberg S3FileIO (AWS SDK v2)
#   s3a:      the same catalog with HadoopFileIO over Hadoop S3A 3.4.2 (the Hadoop
#             line of Spark 4.1), plus Parquet through the S3A magic committer.
#   vended:   S3FileIO on the STS warehouse tfs3sts without any S3 key: the
#             catalog hands out vended credentials (STS sessions, S3-6).
# The two modes run in separate JVMs: iceberg-aws-bundle and the AWS SDK bundle
# of hadoop-aws carry the same classes.
set -uo pipefail
mode="$1"
step="$2"
ICEBERG=1.12.0
TRUST="-Djavax.net.ssl.trustStore=/certs/truststore.jks -Djavax.net.ssl.trustStorePassword=changeit"
WAREHOUSE=tfs3
[[ "$mode" == vended ]] && WAREHOUSE=tfs3sts
common=(
    --master "local[8]" --driver-memory 8g
    --conf spark.jars.ivy=/ivy
    --conf "spark.driver.extraJavaOptions=$TRUST"
    --conf spark.sql.extensions=org.apache.iceberg.spark.extensions.IcebergSparkSessionExtensions
    --conf spark.sql.catalog.lk=org.apache.iceberg.spark.SparkCatalog
    --conf spark.sql.catalog.lk.type=rest
    --conf spark.sql.catalog.lk.uri=http://tf-s3-lakekeeper:8181/catalog
    --conf "spark.sql.catalog.lk.warehouse=$WAREHOUSE"
    --conf spark.ui.enabled=false
)
case "$mode" in
    s3fileio)
        extra=(
            --packages "org.apache.iceberg:iceberg-spark-runtime-4.1_2.13:$ICEBERG,org.apache.iceberg:iceberg-aws-bundle:$ICEBERG"
            --conf spark.sql.catalog.lk.io-impl=org.apache.iceberg.aws.s3.S3FileIO
            --conf "spark.sql.catalog.lk.s3.endpoint=$S3_ENDPOINT"
            --conf spark.sql.catalog.lk.s3.path-style-access=true
            --conf "spark.sql.catalog.lk.s3.access-key-id=$S3_SPARK_AK"
            --conf "spark.sql.catalog.lk.s3.secret-access-key=$S3_SPARK_SK"
            --conf "spark.sql.catalog.lk.client.region=$S3_REGION"
        )
        ;;
    vended)
        extra=(
            --packages "org.apache.iceberg:iceberg-spark-runtime-4.1_2.13:$ICEBERG,org.apache.iceberg:iceberg-aws-bundle:$ICEBERG"
            --conf spark.sql.catalog.lk.io-impl=org.apache.iceberg.aws.s3.S3FileIO
            --conf spark.sql.catalog.lk.header.X-Iceberg-Access-Delegation=vended-credentials
            --conf "spark.sql.catalog.lk.s3.endpoint=$S3_ENDPOINT"
            --conf spark.sql.catalog.lk.s3.path-style-access=true
            --conf "spark.sql.catalog.lk.client.region=$S3_REGION"
        )
        ;;
    s3a)
        extra=(
            --packages "org.apache.iceberg:iceberg-spark-runtime-4.1_2.13:$ICEBERG,org.apache.hadoop:hadoop-aws:3.4.2,org.apache.spark:spark-hadoop-cloud_2.13:4.1.4"
            --conf spark.sql.catalog.lk.io-impl=org.apache.iceberg.hadoop.HadoopFileIO
            --conf spark.hadoop.fs.s3.impl=org.apache.hadoop.fs.s3a.S3AFileSystem
            --conf "spark.hadoop.fs.s3a.endpoint=$S3_ENDPOINT"
            --conf "spark.hadoop.fs.s3a.endpoint.region=$S3_REGION"
            --conf spark.hadoop.fs.s3a.path.style.access=true
            --conf "spark.hadoop.fs.s3a.access.key=$S3_SPARK_AK"
            --conf "spark.hadoop.fs.s3a.secret.key=$S3_SPARK_SK"
            --conf spark.hadoop.fs.s3a.aws.credentials.provider=org.apache.hadoop.fs.s3a.SimpleAWSCredentialsProvider
            --conf spark.hadoop.fs.s3a.committer.name=magic
            --conf spark.hadoop.fs.s3a.committer.magic.enabled=true
            --conf spark.sql.sources.commitProtocolClass=org.apache.spark.internal.io.cloud.PathOutputCommitProtocol
            --conf spark.sql.parquet.output.committer.class=org.apache.spark.internal.io.cloud.BindingParquetOutputCommitter
        )
        ;;
    *) echo "unknown mode $mode"; exit 2 ;;
esac
exec /opt/spark/bin/spark-submit "${common[@]}" "${extra[@]}" /gates/g3/spark_job.py "$mode" "$step"
