use super::{Client, FileRef, RipcordError};
use tokio::io::AsyncWriteExt;

#[uniffi::export(async_runtime = "tokio")]
impl Client {
    /// Swift owns the temporary destination and removes it after previewing.
    pub async fn download_attachment(
        &self,
        file: FileRef,
        destination: String,
    ) -> Result<(), RipcordError> {
        let client = self.open()?;
        let mut response = client
            .download(&format!("{}{}", self.base_url, file.path()))
            .await?;
        let failed = |_| RipcordError::Protocol {
            message: "Could not save the attachment".into(),
        };
        let mut output = tokio::fs::File::create_new(destination)
            .await
            .map_err(failed)?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(ripcord_client::Error::from)?
        {
            output.write_all(&chunk).await.map_err(failed)?;
        }
        output.flush().await.map_err(failed)
    }

    pub async fn read_attachment_range(
        &self,
        file: FileRef,
        offset: i64,
        count: u32,
    ) -> Result<Vec<u8>, RipcordError> {
        Ok(self
            .open()?
            .read_attachment_range(&file, offset, count)
            .await?)
    }
}
