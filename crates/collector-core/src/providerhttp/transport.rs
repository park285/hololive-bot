use std::error::Error as StdError;
use std::io;

use hololive_model::contracts::sourceobservation::{CollectionErrorCode, FailureClass};

use crate::collecterr::{self, CollectError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transport {
    Timeout,
    Transient,
    Unclassified,
}

pub(super) fn transport_error(action: &str, error: &(dyn StdError + 'static)) -> CollectError {
    let message = format!("{action}: {}", collecterr::chain_text(error));
    match transport_class(error) {
        Transport::Timeout => CollectError::new(
            CollectionErrorCode::CollectionTimeout,
            FailureClass::Timeout,
            message,
        ),
        Transport::Transient => CollectError::new(
            CollectionErrorCode::CollectionFailed,
            FailureClass::Transient,
            message,
        ),
        Transport::Unclassified => CollectError::unclassified(message),
    }
}

pub(super) fn transport_class(error: &(dyn StdError + 'static)) -> Transport {
    let mut tls = false;
    let mut incomplete_body = false;
    let mut connect = false;
    let mut denied = false;
    for link in collecterr::chain(error) {
        if timed_out(link) {
            return Transport::Timeout;
        }
        tls |= tls_failure(link);
        incomplete_body |= incomplete(link);
        connect |= link
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_connect);
        denied |= permission_denied(link);
    }
    if tls {
        return Transport::Unclassified;
    }
    if collecterr::is_transient(error) || incomplete_body || (connect && !denied) {
        return Transport::Transient;
    }
    Transport::Unclassified
}

pub(super) fn io_error<'a>(link: &'a (dyn StdError + 'static)) -> Option<&'a io::Error> {
    link.downcast_ref::<io::Error>()
}

pub(super) fn timed_out(link: &(dyn StdError + 'static)) -> bool {
    link.is::<tokio::time::error::Elapsed>()
        || link
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout)
        || io_error(link).is_some_and(|io| io.kind() == io::ErrorKind::TimedOut)
}

pub(super) fn tls_failure(link: &(dyn StdError + 'static)) -> bool {
    link.is::<rustls::Error>()
}

pub(super) fn incomplete(link: &(dyn StdError + 'static)) -> bool {
    link.downcast_ref::<hyper::Error>()
        .is_some_and(hyper::Error::is_incomplete_message)
}

pub(super) fn permission_denied(link: &(dyn StdError + 'static)) -> bool {
    io_error(link).is_some_and(|io| io.kind() == io::ErrorKind::PermissionDenied)
}
