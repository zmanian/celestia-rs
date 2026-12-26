//! Messages that another chain adds to Celestia's.
//!
//! The decoder, the signer check and the amino JSON sign mode read Celestia's
//! messages from tables generated at build time. A program that runs another
//! chain with these crates [`register`]s that chain's own `.proto` files, and
//! the same code then handles its messages. Handlers are the program's own
//! (`sdk::router::MsgRouter`).
//!
//! A registered message is decoded like one that has only a gogoproto Go
//! type, which chain modules outside the Cosmos SDK normally have.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use prost_reflect::{
    Cardinality, DescriptorPool, DynamicMessage, ExtensionDescriptor, FieldDescriptor, Kind,
    MessageDescriptor, Syntax, Value,
};

use crate::signers::Signer;
use crate::wire_table::{self, FieldInfo, MessageInfo};

/// Nested messages that a signer option may lead through.
const SIGNER_DEPTH_MAX: usize = 8;

/// The interface of what a transaction can have as an extension option.
const TX_EXTENSION_OPTION: &str = "cosmos.tx.v1beta1.TxExtensionOptionI";

/// The interface of what an x/authz grant can have.
const AUTHORIZATION: &str = "cosmos.authz.v1beta1.Authorization";

/// A registered set of messages.
#[derive(Debug)]
pub struct Extension {
    descriptors: &'static [u8],
    /// Those of Celestia's messages that `messages` has too.
    replaced: &'static [&'static str],
    pool: DescriptorPool,
    /// Sorted by name.
    messages: Vec<MessageInfo>,
    signer: ExtensionDescriptor,
}

static EXTENSION: OnceLock<Option<Extension>> = OnceLock::new();

/// Adds the messages of `descriptors` to this process: an encoded
/// `FileDescriptorSet` with all imports and with custom options, as `protox`
/// or `protoc --include_imports` writes it. Call it at startup.
///
/// Messages with a `cosmos.msg.v1.signer` option can be sent in transactions.
/// Those whose `cosmos_proto.implements_interface` option has
/// `cosmos.tx.v1beta1.TxExtensionOptionI` can be extension options of one, and
/// those with `cosmos.authz.v1beta1.Authorization` can be in a grant. An `Any`
/// in an authorization needs a `cosmos_proto.accepts_interface` option, and can
/// have the registered messages that implement that interface.
/// A message that Celestia has too stays Celestia's.
///
/// # Errors
///
/// Fails if the descriptors are not usable, or if other messages are already
/// registered or the tables are already in use without these.
pub fn register(descriptors: &'static [u8]) -> Result<(), String> {
    register_with(descriptors, &[])
}

/// [`register`] for a chain that has other fields than Celestia in some of its
/// messages. Those in `replaced` are decoded with the fields in `descriptors`.
/// The generated Rust types stay as they are, so the program has to look for
/// fields that these do not have.
///
/// # Errors
///
/// Like [`register`], and if a message in `replaced` is not in `descriptors`.
pub fn register_with(
    descriptors: &'static [u8],
    replaced: &'static [&'static str],
) -> Result<(), String> {
    let new = Extension::new(descriptors, replaced)?;
    if let Some(name) = replaced.iter().find(|name| new.message(name).is_none()) {
        return Err(format!("{name}: there is no such message"));
    }
    let current = EXTENSION.get_or_init(|| Some(new));
    match current {
        Some(current) if (current.descriptors, current.replaced) == (descriptors, replaced) => {
            Ok(())
        }
        Some(_) => Err("other messages are already registered".into()),
        None => Err("messages must be registered before any is decoded".into()),
    }
}

/// A type URL to register, and one that Celestia registers for the same
/// interfaces.
pub type KnownType = (&'static str, &'static str);

static KNOWN: OnceLock<&'static [KnownType]> = OnceLock::new();

/// Registers types that Celestia has the messages of, but that none of its
/// releases registers, such as the light clients of `08-wasm`. Transactions can
/// then have them in an `Any` that must implement such an interface. Call it at
/// startup.
///
/// # Errors
///
/// Fails if a type is not one of Celestia's, or if other types are already
/// registered or the registry is already in use without these.
pub fn register_known(types: &'static [KnownType]) -> Result<(), String> {
    for type_url in types.iter().flat_map(|(new, like)| [new, like]) {
        let name = type_url.strip_prefix('/').unwrap_or_default();
        if wire_table::builtin(name).is_none() {
            return Err(format!("{type_url}: not one of Celestia's types"));
        }
    }
    if *KNOWN.get_or_init(|| types) == types {
        Ok(())
    } else {
        Err("other types are already registered or in use".into())
    }
}

/// The message with this type URL and the type that it was registered like, if
/// [`register_known`] was given it.
#[must_use]
pub fn known(type_url: &str) -> Option<(&'static MessageInfo, &'static str)> {
    let known = KNOWN.get_or_init(|| &[]);
    let (_, like) = known.iter().find(|(new, _)| *new == type_url)?;
    Some((wire_table::builtin(type_url.strip_prefix('/')?)?, like))
}

/// A type in the interface registry of another chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredType {
    /// With the message's name after a `/`.
    pub type_url: String,
    /// The full names of the interfaces that it is registered for, such as
    /// `cosmos.base.v1beta1.Msg`.
    pub interfaces: Vec<String>,
    /// Whether the Go type's `Unmarshal` ignores the bytes, as that of a stub
    /// for a removed message does.
    pub ignores_bytes: bool,
    /// Whether the Go type has an `UnpackInterfaces` method. Without it, any
    /// `Any` in the message can have every registered type.
    pub unpacks_interfaces: bool,
}

static TYPES: OnceLock<Option<Vec<RegisteredType>>> = OnceLock::new();

/// Replaces Celestia's interface registry by all types of another chain's. A
/// type that is not in it is unknown then, also if Celestia has it. The types'
/// messages are Celestia's or [`register`]ed before. Call it at startup.
///
/// # Errors
///
/// Fails if there is no message for a type, or if the registry is already in
/// use or replaced by another one.
pub fn replace_registry(mut types: Vec<RegisteredType>) -> Result<(), String> {
    types.sort_by(|a, b| a.type_url.cmp(&b.type_url));
    for registered in &types {
        let name = registered.type_url.strip_prefix('/').unwrap_or_default();
        if wire_table::message(name).is_none() {
            return Err(format!("{}: there is no such message", registered.type_url));
        }
    }
    match TYPES.get_or_init(|| Some(types.clone())) {
        Some(current) if *current == types => Ok(()),
        _ => Err("another registry is already in use".into()),
    }
}

/// Whether [`replace_registry`] was called.
#[must_use]
pub fn has_registry() -> bool {
    TYPES.get_or_init(|| None).is_some()
}

/// The type in the registry that replaced Celestia's.
#[must_use]
pub fn registered_type(type_url: &str) -> Option<&'static RegisteredType> {
    let types = TYPES.get_or_init(|| None).as_ref()?;
    let at = types.binary_search_by(|registered| registered.type_url.as_str().cmp(type_url));
    Some(&types[at.ok()?])
}

/// The types in the registry that replaced Celestia's.
#[must_use]
pub fn registered_types() -> &'static [RegisteredType] {
    TYPES.get_or_init(|| None).as_deref().unwrap_or_default()
}

/// The message with this name in the registry that replaced Celestia's.
#[must_use]
pub fn registered_message(name: &str) -> Option<&'static RegisteredType> {
    let types = registered_types();
    let name_of = |registered: &'static RegisteredType| registered.type_url.strip_prefix('/');
    let at = types.binary_search_by(|registered| name_of(registered).unwrap_or_default().cmp(name));
    Some(&types[at.ok()?])
}

/// The registered messages.
#[must_use]
pub fn extension() -> Option<&'static Extension> {
    EXTENSION.get_or_init(|| None).as_ref()
}

impl Extension {
    fn new(descriptors: &'static [u8], replaced: &'static [&'static str]) -> Result<Self, String> {
        let pool = DescriptorPool::decode(descriptors).map_err(|e| e.to_string())?;
        let signer = option(&pool, "cosmos.msg.v1.signer")?;
        let mut messages = message_infos(&pool)?;
        messages.retain(|message| {
            replaced.contains(&message.name) || wire_table::builtin(message.name).is_none()
        });
        for message in &messages {
            if message.map_entry {
                return Err(format!("{}: map fields are not supported", message.name));
            }
        }
        let extension = Self {
            descriptors,
            replaced,
            pool,
            messages,
            signer,
        };
        for message in &extension.messages {
            // Celestia's code knows these.
            if replaced.contains(&message.name) {
                continue;
            }
            if let Some(descriptor) = extension.pool.get_message_by_name(message.name) {
                check_signers(&descriptor, &extension.signer, SIGNER_DEPTH_MAX)?;
                let type_url = format!("/{}", message.name);
                if extension.is_msg(&type_url) || extension.is_tx_extension_option(&type_url) {
                    check_anys(descriptor, None)?;
                } else if extension.is_authorization(&type_url) {
                    check_anys(descriptor, Some(&extension))?;
                }
            }
        }
        Ok(extension)
    }

    /// The descriptors, including those of all imports.
    #[must_use]
    pub fn pool(&self) -> &DescriptorPool {
        &self.pool
    }

    /// The message with this full name, unless Celestia has the same.
    #[must_use]
    pub fn message(&self, name: &str) -> Option<&MessageInfo> {
        self.messages
            .binary_search_by(|message| message.name.cmp(name))
            .ok()
            .map(|i| &self.messages[i])
    }

    /// The message, if it has other fields than Celestia's.
    pub(crate) fn replacement(&self, name: &str) -> Option<&MessageInfo> {
        if self.replaced.contains(&name) {
            self.message(name)
        } else {
            None
        }
    }

    fn descriptor(&self, type_url: &str) -> Option<MessageDescriptor> {
        let name = self.message(type_url.strip_prefix('/')?)?.name;
        self.pool.get_message_by_name(name)
    }

    /// Whether the message can be sent in a transaction.
    #[must_use]
    pub fn is_msg(&self, type_url: &str) -> bool {
        self.descriptor(type_url)
            .is_some_and(|message| !signer_fields(&message, &self.signer).is_empty())
    }

    /// Whether a transaction can have the message as an extension option.
    #[must_use]
    pub fn is_tx_extension_option(&self, type_url: &str) -> bool {
        self.implements(type_url, TX_EXTENSION_OPTION)
    }

    /// Whether an x/authz grant can have the message.
    #[must_use]
    pub fn is_authorization(&self, type_url: &str) -> bool {
        self.implements(type_url, AUTHORIZATION)
    }

    /// Whether the message's `cosmos_proto.implements_interface` option has
    /// this interface.
    #[must_use]
    pub fn implements(&self, type_url: &str, interface: &str) -> bool {
        let option = (self.pool).get_extension_by_name("cosmos_proto.implements_interface");
        let (Some(option), Some(message)) = (option, self.descriptor(type_url)) else {
            return false;
        };
        matches!(message.options().get_extension(&option).as_ref(), Value::List(names)
            if names.iter().any(|name| name.as_str() == Some(interface)))
    }

    /// The `cosmos_proto.accepts_interface` option of a field of the message.
    #[must_use]
    pub fn accepted_interface(&self, message: &str, field: u32) -> Option<String> {
        let message = self.pool.get_message_by_name(message)?;
        self.accepts(&message.get_field(field)?)
    }

    fn accepts(&self, field: &FieldDescriptor) -> Option<String> {
        let option = (self.pool).get_extension_by_name("cosmos_proto.accepts_interface")?;
        let options = field.options();
        let interface = options.get_extension(&option).as_str()?.to_owned();
        (!interface.is_empty()).then_some(interface)
    }

    /// What `dynamicpb` rejects in bytes that gogoproto accepted. `None` for a
    /// message that is not registered.
    pub(crate) fn check(&self, type_url: &str, value: &[u8]) -> Option<Result<(), String>> {
        let descriptor = self.descriptor(type_url)?;
        let decoded = DynamicMessage::decode(descriptor, value);
        Some(decoded.map(|_| ()).map_err(|e| e.to_string()))
    }

    /// The message's signers. `None` for a message without any.
    pub(crate) fn signers(
        &self,
        type_url: &str,
        value: &[u8],
    ) -> Option<Result<Vec<Signer>, prost_reflect::prost::DecodeError>> {
        if !self.is_msg(type_url) {
            return None;
        }
        let descriptor = self.descriptor(type_url)?;
        Some(DynamicMessage::decode(descriptor, value).map(|message| {
            let mut signers = vec![];
            read_signers(&message, &self.signer, SIGNER_DEPTH_MAX, &mut signers);
            signers
        }))
    }
}

fn option(pool: &DescriptorPool, name: &str) -> Result<ExtensionDescriptor, String> {
    pool.get_extension_by_name(name)
        .ok_or_else(|| format!("the descriptors do not have the option {name}"))
}

fn signer_fields(message: &MessageDescriptor, signer: &ExtensionDescriptor) -> Vec<String> {
    let options = message.options();
    match options.get_extension(signer).as_ref() {
        Value::List(names) => names
            .iter()
            .filter_map(|name| name.as_str().map(str::to_owned))
            .collect(),
        _ => vec![],
    }
}

/// Checks that [`read_signers`] can read the message's signers.
fn check_signers(
    message: &MessageDescriptor,
    signer: &ExtensionDescriptor,
    depth: usize,
) -> Result<(), String> {
    for name in signer_fields(message, signer) {
        let supported = match message.get_field_by_name(&name).map(|field| field.kind()) {
            Some(Kind::String | Kind::Bytes) => true,
            Some(Kind::Message(inner)) if depth > 0 => {
                check_signers(&inner, signer, depth - 1)?;
                !signer_fields(&inner, signer).is_empty()
            }
            _ => false,
        };
        if !supported {
            let message = message.full_name();
            return Err(format!("{message}: signer field {name} is not supported"));
        }
    }
    Ok(())
}

/// Checks that the decoder knows which interface each `Any` in the message
/// must implement. It does not without the `extension` that has the message.
fn check_anys(message: MessageDescriptor, extension: Option<&Extension>) -> Result<(), String> {
    let name = message.full_name().to_owned();
    let mut seen = BTreeSet::from([name.clone()]);
    let mut waiting = vec![message];
    while let Some(message) = waiting.pop() {
        for field in message.fields() {
            let Kind::Message(inner) = field.kind() else {
                continue;
            };
            if inner.full_name() == "google.protobuf.Any" {
                if extension.is_some_and(|extension| {
                    extension.message(message.full_name()).is_some()
                        && extension.accepts(&field).is_some()
                }) {
                    continue;
                }
                return Err(format!("{name}: an Any is not supported in it"));
            }
            if seen.insert(inner.full_name().to_owned()) {
                waiting.push(inner);
            }
        }
    }
    Ok(())
}

fn read_signers(
    message: &DynamicMessage,
    signer: &ExtensionDescriptor,
    depth: usize,
    signers: &mut Vec<Signer>,
) {
    use prost_reflect::ReflectMessage as _;
    for name in signer_fields(&message.descriptor(), signer) {
        let Some(field) = message.get_field_by_name(&name) else {
            continue;
        };
        let values = match field.as_ref() {
            Value::List(values) => values.as_slice(),
            value => std::slice::from_ref(value),
        };
        for value in values {
            match value {
                Value::String(address) => {
                    let address = gostr::from_go_bytes(address.as_bytes()).into_owned();
                    signers.push(Signer::Str(address));
                }
                Value::Bytes(address) => signers.push(Signer::Raw(address.to_vec())),
                Value::Message(inner) if depth > 0 => {
                    read_signers(inner, signer, depth - 1, signers);
                }
                _ => {}
            }
        }
    }
}

/// gogoproto's name of a field, which its errors have: `(gogoproto.customname)`,
/// the type's name if the field is embedded, or `CamelCase` of the field's name.
fn go_name(
    field: &FieldDescriptor,
    custom_name: &ExtensionDescriptor,
    embed: &ExtensionDescriptor,
) -> String {
    let options = field.options();
    if let Some(name) = options.get_extension(custom_name).as_str()
        && !name.is_empty()
    {
        return name.to_owned();
    }
    if options.get_extension(embed).as_bool() == Some(true)
        && let Kind::Message(message) = field.kind()
    {
        return message.name().to_owned();
    }
    let mut name = String::new();
    let mut is_start = true;
    let mut chars = field.name().chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' && !name.is_empty() && chars.peek().is_some_and(char::is_ascii_lowercase) {
            is_start = true;
            continue;
        }
        if c == '_' && name.is_empty() {
            name.push('X');
            continue;
        }
        name.push(if is_start { c.to_ascii_uppercase() } else { c });
        is_start = !c.is_ascii_lowercase();
    }
    name
}

/// `FieldDescriptor::is_packed` of prost-reflect 0.14 is wrong for a proto3
/// field that has any other option.
fn is_packed(field: &FieldDescriptor) -> bool {
    let is_scalar = !matches!(field.kind(), Kind::Message(_) | Kind::String | Kind::Bytes);
    let options = field.field_descriptor_proto().options.as_ref();
    let is_proto3 = field.parent_message().parent_file().syntax() == Syntax::Proto3;
    is_scalar
        && field.cardinality() == Cardinality::Repeated
        && options
            .and_then(|options| options.packed)
            .unwrap_or(is_proto3)
}

/// What [`wire_table`] has for every message of `pool`, sorted by name.
///
/// # Errors
///
/// Fails if `pool` does not have the gogoproto options.
pub fn message_infos(pool: &DescriptorPool) -> Result<Vec<MessageInfo>, String> {
    let nullable = option(pool, "gogoproto.nullable")?;
    let custom_type = option(pool, "gogoproto.customtype")?;
    let std_time = option(pool, "gogoproto.stdtime")?;
    let std_duration = option(pool, "gogoproto.stdduration")?;
    let custom_name = option(pool, "gogoproto.customname")?;
    let embed = option(pool, "gogoproto.embed")?;
    let field_info = |field: &FieldDescriptor| {
        let proto = field.field_descriptor_proto();
        let options = field.options();
        // `None` if the option is not set.
        let flag = |option: &ExtensionDescriptor| {
            options
                .has_extension(option)
                .then(|| options.get_extension(option).as_bool().unwrap_or(false))
        };
        let custom = options.get_extension(&custom_type);
        FieldInfo {
            number: field.number(),
            ty: u8::try_from(proto.r#type.unwrap_or_default()).unwrap_or_default(),
            repeated: field.cardinality() == Cardinality::Repeated,
            packed: is_packed(field),
            type_name: match field.kind() {
                Kind::Message(message) => leak(message.full_name()),
                Kind::Enum(kind) => leak(kind.full_name()),
                _ => "",
            },
            custom: leak(custom.as_str().unwrap_or_default()),
            std_time: flag(&std_time).unwrap_or(false),
            std_duration: flag(&std_duration).unwrap_or(false),
            nullable: flag(&nullable).unwrap_or(true),
            oneof: match proto.oneof_index {
                Some(index) if !proto.proto3_optional() => index,
                _ => -1,
            },
            go_name: leak(&go_name(field, &custom_name, &embed)),
        }
    };
    let mut messages: Vec<_> = pool
        .all_messages()
        .map(|message| {
            let mut fields: Vec<_> = message.fields().map(|field| field_info(&field)).collect();
            fields.sort_by_key(|field| field.number);
            MessageInfo {
                name: leak(message.full_name()),
                map_entry: message.is_map_entry(),
                fields: Vec::leak(fields),
            }
        })
        .collect();
    messages.sort_by_key(|message| message.name);
    Ok(messages)
}

/// The tables live as long as the process.
fn leak(text: &str) -> &'static str {
    if text.is_empty() {
        return "";
    }
    String::leak(text.to_owned())
}
