use serde::{Deserialize, Serialize};
use std::env::consts::{ARCH, OS};
use std::error::Error;
#[derive(Debug, Serialize, Deserialize)]
struct Resposta {
    result: Vec<Jdk>,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct Jdk {
    pub id: String,
    pub archive_type: String,
    pub distribution: String,
    pub major_version: u32,
    pub java_version: String,
    pub distribution_version: String,
    pub jdk_version: u32,
    pub latest_build_available: Option<bool>,
    pub release_status: String,
    pub term_of_support: Option<String>,
    pub operating_system: String,
    pub lib_c_type: Option<String>,
    pub architecture: String,
    pub fpu: Option<String>,
    pub package_type: String,
    pub javafx_bundled: bool,
    pub directly_downloadable: bool,
    pub filename: String,
    pub links: PackageLinks,
    pub free_use_in_production: Option<bool>,
    pub tck_tested: Option<String>,
    pub tck_cert_uri: Option<String>,
    pub aqavit_certified: Option<String>,
    pub aqavit_cert_uri: Option<String>,
    pub size: Option<i64>,
    #[serde(default)]
    pub feature: Vec<String>,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct PackageLinks {
    pub pkg_info_uri: String,
    pub pkg_download_redirect: String,
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let arch = match ARCH {
        "x86_64" => "x64",
        _ => ARCH,
    };
    let client = reqwest::Client::builder()
        .tcp_nodelay(true)
        .user_agent("bean package manager")
        .build()
        .expect("error creating a http client");
    let response=client.get(format!("https://api.foojay.io/disco/v3.0/packages?operating_system={}&architecture={}&archive_type=tar.gz&package_type=jdk&directly_downloadable=true",OS,arch)).send().await?;
    let body = response.json::<Resposta>().await?;
    println!("{:?}", body.result[0]);
    Ok(())
}
