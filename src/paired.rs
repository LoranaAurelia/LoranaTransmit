//! Optional private test distribution. Only the exact packaged leaf may use
//! the fixture DNS identity. Both branches retain WebPKI and signature checks.
use rustls::{
    DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use std::sync::Arc;

#[derive(Debug)]
pub(crate) struct Paired {
    leaf: CertificateDer<'static>,
    private: Arc<WebPkiServerVerifier>,
    public: Arc<WebPkiServerVerifier>,
}

impl Paired {
    pub(crate) fn new(leaf: CertificateDer<'static>) -> anyhow::Result<Self> {
        let mut private = RootCertStore::empty();
        private.add(leaf.clone())?;
        let public = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Ok(Self {
            leaf,
            private: WebPkiServerVerifier::builder(Arc::new(private)).build()?,
            public: WebPkiServerVerifier::builder(Arc::new(public)).build()?,
        })
    }
}

impl ServerCertVerifier for Paired {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if leaf == &self.leaf {
            let identity = ServerName::try_from("relay.hyp.test").expect("fixed DNS identity");
            self.private
                .verify_server_cert(leaf, chain, &identity, ocsp, now)
        } else {
            self.public.verify_server_cert(leaf, chain, name, ocsp, now)
        }
    }

    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.public.verify_tls12_signature(msg, cert, sig)
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.public.verify_tls13_signature(msg, cert, sig)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.public.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_leaf_can_use_fixture_identity() {
        let issue = |name: &str| {
            rcgen::generate_simple_self_signed(vec![name.into()])
                .unwrap()
                .cert
                .der()
                .clone()
        };
        let leaf = issue("relay.hyp.test");
        let other = issue("relay.hyp.test");
        let verifier = Paired::new(leaf.clone()).unwrap();
        let host = ServerName::try_from("play.example.org").unwrap();
        assert!(
            verifier
                .verify_server_cert(&leaf, &[], &host, &[], UnixTime::now())
                .is_ok()
        );
        assert!(
            verifier
                .verify_server_cert(&other, &[], &host, &[], UnixTime::now())
                .is_err()
        );
        let wrong = issue("wrong.test");
        assert!(
            Paired::new(wrong.clone())
                .unwrap()
                .verify_server_cert(&wrong, &[], &host, &[], UnixTime::now())
                .is_err()
        );
    }
}
