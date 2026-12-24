//! SOAP services as data: what a foreign service offers (WSDL with its XSD
//! files), the messages of its operations and the headers around them.
//!
//! Nothing here opens a connection. Whoever uses the crate fetches the files a
//! description refers to and sends the messages, under its own rules.
//!
//!   read        XML from another system, within limits and without DTD
//!   files       the files of a description: from an address, a file or a ZIP
//!   schema      the types of a message, from XSD
//!   wsdl        endpoints and operations, from WSDL 1.1
//!   policy      what an endpoint asks of its callers, from WS-Policy
//!   value       a message as JSON and back
//!   message     the envelope and its fault, SOAP 1.1 and 1.2
//!   addressing  WS-Addressing 1.0
//!   security    WS-Security 1.1: user name and password
//!   service     our own flow offered as a SOAP service: its WSDL and messages

pub mod addressing;
pub mod files;
pub mod message;
pub mod policy;
pub mod read;
pub mod schema;
pub mod security;
pub mod service;
pub mod value;
mod work;
pub mod wsdl;
mod xml;
