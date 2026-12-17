//! Pod exec stream handling and timeout enforcement.

use k8s_openapi::api::core::v1::Pod;
use kube::Client;
use kube::api::{Api, AttachParams};
use tokio::io::AsyncRead;

use crate::kube::spec::{ExecOutput, ExecRequest};
use crate::kube::{KubeError, POD};

/// Runs a command in a pod, bounded by the request timeout.
pub(super) async fn run(client: &Client, request: ExecRequest) -> Result<ExecOutput, KubeError> {
    let pod = request.pod.clone();
    let timeout = request.timeout;
    tokio::time::timeout(timeout, command(client, request))
        .await
        .map_err(|_| KubeError::exec(pod, format!("command timed out after {timeout:?}")))?
}

async fn command(client: &Client, request: ExecRequest) -> Result<ExecOutput, KubeError> {
    let api: Api<Pod> = Api::namespaced(client.clone(), &request.namespace);
    let mut params = AttachParams::default().stdout(true).stderr(true);
    if let Some(container) = &request.container {
        params = params.container(container.clone());
    }
    let mut process = api
        .exec(&request.pod, request.command.clone(), &params)
        .await
        .map_err(|source| KubeError::api(POD.kind, request.pod.clone(), source))?;

    // Read streams to EOF before joining, then inspect the status
    // object. A non-zero exit is reported through the status, not as
    // a transport error.
    let status = process.take_status();
    let stdout = read_exec_stream(process.stdout(), &request.pod).await?;
    let mut stderr = read_exec_stream(process.stderr(), &request.pod).await?;
    // The remote-command protocol sends a Status object on success as
    // well as on failure, so inspect it instead of treating every
    // status as an error.
    let success = match status {
        Some(status) => match status.await {
            Some(status) if status.status.as_deref() == Some("Failure") => {
                if stderr.is_empty() {
                    stderr = status.message.unwrap_or_default();
                }
                false
            }
            _ => true,
        },
        None => true,
    };
    process
        .join()
        .await
        .map_err(|source| KubeError::exec(request.pod.clone(), source.to_string()))?;
    Ok(ExecOutput {
        stdout,
        stderr,
        success,
    })
}

async fn read_exec_stream<R>(reader: Option<R>, pod: &str) -> Result<String, KubeError>
where
    R: AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;

    let Some(mut reader) = reader else {
        return Ok(String::new());
    };
    let mut output = String::new();
    reader
        .read_to_string(&mut output)
        .await
        .map_err(|source| KubeError::exec(pod, source.to_string()))?;
    Ok(output)
}
