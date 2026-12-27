use nsh_bluetooth::{BluetoothError, Central, DeviceId, ScanFilter};

pub async fn find_first_device() -> Result<Option<DeviceId>, BluetoothError> {
    let central = Central::platform_central();
    let mut stream = central.scan(ScanFilter::default()).await?;
    let first = stream.recv().await.map(|result| result.id);
    stream.stop().await;
    Ok(first)
}
