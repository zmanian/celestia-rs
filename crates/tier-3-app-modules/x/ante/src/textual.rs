//! `SIGN_MODE_TEXTUAL` (`x/tx/signing/textual` v0.14): a transaction as the
//! screens of text that a hardware wallet shows, in CBOR. Celestia does not
//! enable it, see [`crate::signing::Descriptors`].

use celestia_proto::cosmos::bank::v1beta1::Metadata;
use math::LegacyDec;
use prost_reflect::{
    Cardinality, DynamicMessage, ExtensionDescriptor, FieldDescriptor, Kind, ReflectMessage as _,
    Value,
};
use sdk::Context;
use sdk::tx::Tx;

use crate::aminojson::{self, format_rfc3339};
use crate::signing::SignerData;
use crate::{Fail, R};

/// What is shown at once.
#[derive(Default)]
struct Screen {
    title: String,
    content: Vec<u8>,
    indent: u64,
    is_expert: bool,
}

/// Why there are no screens: an error that Go returns, or what ends the
/// transaction.
enum Stop {
    Error(String),
    Fail(Fail),
}

impl From<String> for Stop {
    fn from(error: String) -> Self {
        Self::Error(error)
    }
}

type Screens = Result<Vec<Screen>, Stop>;

/// `SignModeHandler.GetSignBytes`. Looks up how to show each coin, which
/// takes gas.
pub(crate) fn sign_bytes(
    ctx: &mut Context<'_>,
    signer: &SignerData,
    tx: &Tx,
) -> R<Result<Vec<u8>, String>> {
    match (|| Renderer::new(ctx)?.transaction(signer, tx))() {
        Ok(screens) => Ok(Ok(encode(&screens))),
        Err(Stop::Error(error)) => Ok(Err(error)),
        Err(Stop::Fail(fail)) => Err(fail),
    }
}

struct Renderer<'a, 'b> {
    ctx: &'a mut Context<'b>,
    scalar: ExtensionDescriptor,
}

impl<'a, 'b> Renderer<'a, 'b> {
    fn new(ctx: &'a mut Context<'b>) -> Result<Self, Stop> {
        let scalar = aminojson::ext("cosmos_proto.scalar")?;
        Ok(Self { ctx, scalar })
    }

    fn other_signers(auth: &DynamicMessage, signer: &SignerData) -> Result<Vec<Value>, Stop> {
        let mut others = vec![];
        let infos = auth.get_field_by_name("signer_infos");
        for info in infos.iter().filter_map(|all| all.as_list()).flatten() {
            let Some(info) = info.as_message() else {
                continue;
            };
            if !info.has_field_by_name("public_key") {
                return nil_pointer();
            }
            let key = info.get_field_by_name("public_key");
            let key = key.as_deref().and_then(Value::as_message);
            if key.is_some_and(|key| bytes(key, "value") != signer.pub_key.value) {
                others.push(Value::Message(info.clone()));
            }
        }
        Ok(others)
    }

    fn add_signer(
        &mut self,
        signer: &SignerData,
        add: &mut impl FnMut(&str, bool, Vec<Screen>),
    ) -> Result<(), Stop> {
        let text = |text: &str| vec![screen(text)];
        if !signer.chain_id.is_empty() {
            add("Chain id", false, text(&signer.chain_id));
        }
        if signer.account_number != 0 {
            let number = format_int(signer.account_number.to_string().as_bytes())?;
            add("Account number", false, vec![screen(number)]);
        }
        if signer.sequence != 0 {
            let sequence = format_int(signer.sequence.to_string().as_bytes())?;
            add("Sequence", false, vec![screen(sequence)]);
        }
        if !signer.address.is_empty() {
            add("Address", true, text(&signer.address));
        }
        let key = self.any(&signer.pub_key.type_url, &signer.pub_key.value)?;
        add("Public key", true, key);
        Ok(())
    }

    /// `txValueRenderer.Format`.
    fn transaction(&mut self, signer: &SignerData, tx: &Tx) -> Screens {
        let body = aminojson::decode_generated(
            aminojson::message("cosmos.tx.v1beta1.TxBody")?,
            &tx.body_bytes,
        )?;
        let auth = aminojson::decode_generated(
            aminojson::message("cosmos.tx.v1beta1.AuthInfo")?,
            &tx.auth_info_bytes,
        )?;
        let fee = auth.get_field_by_name("fee");
        let Some(fee) = fee.as_deref().and_then(Value::as_message) else {
            return nil_pointer();
        };
        let others = Self::other_signers(&auth, signer)?;
        let mut screens = vec![];
        let mut add = |title: &str, is_expert: bool, mut field: Vec<Screen>| {
            if let Some(first) = field.first_mut() {
                title.clone_into(&mut first.title);
            }
            for screen in &mut field {
                screen.is_expert |= is_expert;
            }
            screens.append(&mut field);
        };
        self.add_signer(signer, &mut add)?;
        if let Some(mut messages) = self.field(&body, "messages", "Message")? {
            let count = list_len(&body, "messages");
            let plural = if count == 1 { "" } else { "s" };
            messages[0].content = format!("This transaction has {count} Message{plural}").into();
            add("", false, messages);
        }
        let mut fields = |of: &DynamicMessage, name, title, is_expert| {
            if let Some(field) = self.field(of, name, title)? {
                add(title, is_expert, field);
            }
            Ok::<_, Stop>(())
        };
        fields(&body, "memo", "Memo", false)?;
        fields(fee, "amount", "Fees", false)?;
        fields(fee, "payer", "Fee payer", true)?;
        fields(fee, "granter", "Fee granter", true)?;
        fields(fee, "gas_limit", "Gas limit", true)?;
        fields(&body, "timeout_height", "Timeout height", true)?;
        if !others.is_empty() {
            let mut only_others = DynamicMessage::new(auth.descriptor());
            only_others.set_field_by_name("signer_infos", Value::List(others));
            fields(&only_others, "signer_infos", "Other signer", true)?;
        }
        let options = "Extension options";
        fields(&body, "extension_options", options, true)?;
        let options = "Non critical extension options";
        fields(&body, "non_critical_extension_options", options, true)?;
        let mut raw = vec![];
        for part in [&tx.body_bytes, &tx.auth_info_bytes] {
            raw.extend_from_slice(&(part.len() as u64).to_be_bytes());
            raw.extend_from_slice(part);
        }
        let hash = hex::encode(hash::sha256(&raw));
        add("Hash of raw bytes", true, vec![screen(hash)]);
        let mut fields = |name, title| {
            if let Some(field) = self.field(&body, name, title)? {
                add(title, true, field);
            }
            Ok::<_, Stop>(())
        };
        fields("unordered", "Unordered")?;
        fields("timeout_timestamp", "Timeout timestamp")?;
        Ok(screens)
    }

    /// A field with the indents that it has at the top, or `None` if it is
    /// not set. Go names the elements of a list after the field.
    fn field(
        &mut self,
        message: &DynamicMessage,
        name: &str,
        title: &str,
    ) -> Result<Option<Vec<Screen>>, Stop> {
        let descriptor = message.descriptor();
        let field = descriptor.get_field_by_name(name);
        match field.filter(|field| message.has_field(field)) {
            Some(field) => self
                .value(&field, &message.get_field(&field), title)
                .map(Some),
            None => Ok(None),
        }
    }

    /// The value of a field, which may be a list.
    fn value(&mut self, field: &FieldDescriptor, value: &Value, title: &str) -> Screens {
        if field.is_map() {
            return error("value renderers cannot format value of type map");
        }
        if field.cardinality() != Cardinality::Repeated {
            return self.single(field, value);
        }
        let values = value.as_list().unwrap_or_default();
        let kind = field.kind();
        let kind = match &kind {
            Kind::Message(message) if message.full_name() == COIN => {
                let coins = values.iter().filter_map(Value::as_message);
                return self.coins(coins);
            }
            Kind::Message(message) => sentence_case(message.name()),
            Kind::Enum(kind) => sentence_case(kind.name()),
            kind => sentence_case(&format!("{kind:?}")),
        };
        let mut screens = vec![screen(format!("{} {kind}", values.len()))];
        for (i, value) in values.iter().enumerate() {
            let mut element = self.single(field, value)?;
            element[0].title = format!("{title} ({}/{})", i + 1, values.len());
            screens.extend(element.into_iter().map(indented));
        }
        screens.push(screen(format!("End of {title}")));
        Ok(screens)
    }

    fn single(&mut self, field: &FieldDescriptor, value: &Value) -> Screens {
        let content = match value {
            Value::Message(message) => return self.message(message),
            Value::String(text) => {
                let text = gostr::to_go_bytes(text);
                let options = field.options();
                let scalar = options.get_extension(&self.scalar);
                match scalar.as_str() {
                    Some("cosmos.Int") => format_int(&text)?,
                    Some("cosmos.Dec") => format_any_dec(&text)?,
                    _ => text.into_owned(),
                }
            }
            Value::Bytes(bytes) if bytes.len() <= 35 => format_hex(bytes).into(),
            Value::Bytes(bytes) => format!("SHA-256={}", format_hex(&hash::sha256(bytes))).into(),
            Value::Bool(true) => b"True".to_vec(),
            Value::Bool(false) => b"False".to_vec(),
            Value::EnumNumber(number) => {
                let kind = field.kind();
                let variant = kind.as_enum().and_then(|kind| kind.get_value(*number));
                let name = kind.as_enum().map_or("", |kind| kind.full_name());
                let variant = variant
                    .ok_or_else(|| format!("cannot get enum {name} variant of number {number}"))?;
                variant.name().to_owned().into()
            }
            number => {
                let number = match (field.kind(), number) {
                    (Kind::Uint32, Value::U32(n)) => n.to_string(),
                    (Kind::Uint64, Value::U64(n)) => n.to_string(),
                    (Kind::Int32, Value::I32(n)) => n.to_string(),
                    (Kind::Int64, Value::I64(n)) => n.to_string(),
                    (kind, _) => {
                        let kind = format!("{kind:?}").to_lowercase();
                        return error(format!(
                            "value renderers cannot format value of type {kind}"
                        ));
                    }
                };
                format_int(number.as_bytes())?
            }
        };
        Ok(vec![screen(content)])
    }

    /// A message with its header, if it has one.
    fn message(&mut self, message: &DynamicMessage) -> Screens {
        let descriptor = message.descriptor();
        match descriptor.full_name() {
            COIN => return self.coins(core::iter::once(message)),
            "google.protobuf.Any" => {
                return self.any(&text(message, "type_url"), &bytes(message, "value"));
            }
            "google.protobuf.Duration" => {
                let duration = format_duration(
                    aminojson::int_field(message, "seconds")?,
                    aminojson::int_field(message, "nanos")?,
                )?;
                return Ok(vec![screen(duration)]);
            }
            "google.protobuf.Timestamp" => {
                let time = format_rfc3339(
                    aminojson::int_field(message, "seconds")?,
                    aminojson::int_field(message, "nanos")?,
                );
                return Ok(vec![screen(time)]);
            }
            _ => {}
        }
        let mut screens = vec![screen(format!("{} object", descriptor.name()))];
        let mut fields: Vec<_> = descriptor.fields().collect();
        fields.sort_by_key(FieldDescriptor::number);
        for field in fields.iter().filter(|field| message.has_field(field)) {
            let title = sentence_case(field.name());
            let mut shown = self.value(field, &message.get_field(field), &title)?;
            shown[0].title = title;
            screens.extend(shown.into_iter().map(indented));
        }
        Ok(screens)
    }

    /// `anyValueRenderer.Format`: the type URL is the header of the message.
    fn any(&mut self, type_url: &str, value: &[u8]) -> Screens {
        let message = aminojson::unpack(type_url, value)?;
        let mut screens = self.message(&message)?;
        let header = screen(gostr::to_go_bytes(type_url));
        let has_header = !matches!(
            message.descriptor().full_name(),
            COIN | "google.protobuf.Any" | "google.protobuf.Duration" | "google.protobuf.Timestamp"
        );
        if has_header {
            screens[0] = header;
            return Ok(screens);
        }
        let mut all = vec![header];
        all.extend(screens.into_iter().map(indented));
        Ok(all)
    }

    /// `FormatCoins`, after looking up all of them.
    fn coins<'m>(&mut self, coins: impl Iterator<Item = &'m DynamicMessage>) -> Screens {
        let mut described = vec![];
        for coin in coins {
            let denom = text(coin, "denom");
            described.push((text(coin, "amount"), self.metadata(&denom)?, denom));
        }
        if described.is_empty() {
            return Ok(vec![screen("zero")]);
        }
        let mut formatted = vec![];
        for (amount, metadata, denom) in &described {
            let coin = format_coin(amount, denom, metadata.as_ref())?;
            if coin.contains(&b',') {
                let coin = String::from_utf8_lossy(&coin);
                return error(format!("coin {coin} contains a comma"));
            }
            formatted.push(coin);
        }
        // By what is between the first two spaces.
        formatted.sort_by(|a, b| {
            let denom = |coin: &[u8]| coin.split(|c| *c == b' ').nth(1).map(<[u8]>::to_vec);
            denom(a).cmp(&denom(b))
        });
        Ok(vec![screen(formatted.join(&b", "[..]))])
    }

    /// `NewBankKeeperCoinMetadataQueryFn`.
    fn metadata(&mut self, denom: &str) -> Result<Option<Metadata>, Stop> {
        if !is_valid_denom(denom) {
            return error(format!(
                "rpc error: code = InvalidArgument desc = invalid denom: {}",
                gostr::lossy(denom)
            ));
        }
        x_bank::denom_metadata(self.ctx, denom).map_err(|e| Stop::Fail(e.into()))
    }
}

const COIN: &str = "cosmos.base.v1beta1.Coin";

fn error<T>(error: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Error(error.into()))
}

fn nil_pointer<T>() -> Result<T, Stop> {
    let text = "runtime error: invalid memory address or nil pointer dereference";
    Err(Stop::Fail(Fail::Panic(text.into())))
}

fn screen(content: impl Into<Vec<u8>>) -> Screen {
    Screen {
        content: content.into(),
        ..Screen::default()
    }
}

fn indented(mut screen: Screen) -> Screen {
    screen.indent += 1;
    screen
}

fn text(message: &DynamicMessage, name: &str) -> String {
    let value = message.get_field_by_name(name);
    let value = value.as_deref().and_then(Value::as_str);
    value.unwrap_or_default().to_owned()
}

fn bytes(message: &DynamicMessage, name: &str) -> Vec<u8> {
    let value = message.get_field_by_name(name);
    let value = value.as_deref().and_then(Value::as_bytes);
    value.map(|bytes| bytes.to_vec()).unwrap_or_default()
}

fn list_len(message: &DynamicMessage, name: &str) -> usize {
    let value = message.get_field_by_name(name);
    value
        .as_deref()
        .and_then(Value::as_list)
        .map_or(0, <[Value]>::len)
}

/// `toSentenceCase`.
fn sentence_case(name: &str) -> String {
    let mut name = name.replace('_', " ");
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    name
}

/// `sdk.ValidateDenom`.
fn is_valid_denom(denom: &str) -> bool {
    let is_allowed = |c: u8| c.is_ascii_alphanumeric() || b"/:._-".contains(&c);
    (3..=128).contains(&denom.len())
        && denom.as_bytes()[0].is_ascii_alphabetic()
        && denom.bytes().all(is_allowed)
}

/// `toHex`: in groups of two bytes.
fn format_hex(bytes: &[u8]) -> String {
    let groups: Vec<_> = bytes.chunks(2).map(hex::encode_upper).collect();
    groups.join(" ")
}

fn has_only_digits(text: &[u8]) -> bool {
    !text.is_empty() && text.iter().all(u8::is_ascii_digit)
}

/// `math.FormatInt`.
fn format_int(text: &[u8]) -> Result<Vec<u8>, String> {
    if text.is_empty() {
        return Err("cannot format empty string".into());
    }
    let digits = text.strip_prefix(b"-");
    let mut out = digits.map_or(vec![], |_| vec![b'-']);
    let mut digits = digits.unwrap_or(text);
    if digits.len() > 1 {
        let zeros = digits.iter().take_while(|c| **c == b'0').count();
        digits = &digits[zeros..];
    }
    if !has_only_digits(digits) {
        return Err(format!(
            "expecting only digits 0-9, but got non-digits in {}",
            gostr::quote(&gostr::from_go_bytes(digits))
        ));
    }
    for (i, digit) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(b'\'');
        }
        out.push(*digit);
    }
    Ok(out)
}

/// `math.FormatDec`.
fn format_dec(text: &[u8]) -> Result<Vec<u8>, String> {
    let parts: Vec<_> = text.split(|c| *c == b'.').collect();
    let (whole, fraction) = match parts[..] {
        [whole] => (whole, &b""[..]),
        [whole, fraction] => (whole, fraction),
        _ => {
            let text = String::from_utf8_lossy(text);
            return Err(format!("invalid decimal: too many points in {text}"));
        }
    };
    let mut out = format_int(whole)?;
    let zeros = fraction.iter().rev().take_while(|c| **c == b'0').count();
    let fraction = &fraction[..fraction.len() - zeros];
    if !fraction.is_empty() {
        if !has_only_digits(fraction) {
            return Err(format!(
                "non-digits detected after decimal point in: {}",
                gostr::quote(&gostr::from_go_bytes(fraction))
            ));
        }
        out.push(b'.');
        out.extend_from_slice(fraction);
    }
    Ok(out)
}

/// `decValueRenderer.Format`. Without a point it is the number of its last
/// decimals.
fn format_any_dec(text: &[u8]) -> Result<Vec<u8>, String> {
    if text.contains(&b'.') {
        return format_dec(text);
    }
    let digits = text.strip_prefix(b"+").or_else(|| text.strip_prefix(b"-"));
    if !has_only_digits(digits.unwrap_or(text)) {
        let text = String::from_utf8_lossy(text);
        return Err(format!("invalid decimal: {text}"));
    }
    let digits = String::from_utf8_lossy(digits.unwrap_or(text));
    let digits = digits.trim_start_matches('0');
    let is_negative = text.starts_with(b"-") && !digits.is_empty();
    let digits = format!("{digits:0>19}");
    let (whole, fraction) = digits.split_at(digits.len() - 18);
    let sign = if is_negative { "-" } else { "" };
    format_dec(format!("{sign}{whole}.{fraction}").as_bytes())
}

/// `formatCoin`.
fn format_coin(amount: &str, denom: &str, metadata: Option<&Metadata>) -> Result<Vec<u8>, Stop> {
    let with_denom = |mut amount: Vec<u8>, denom: &str| {
        amount.push(b' ');
        amount.extend_from_slice(&gostr::to_go_bytes(denom));
        amount
    };
    let bytes = gostr::to_go_bytes(amount);
    let shown = metadata.map_or("", |metadata| &metadata.display);
    let Some(metadata) = metadata.filter(|_| !shown.is_empty() && shown != denom) else {
        return Ok(with_denom(format_dec(&bytes)?, denom));
    };
    let exponent_of = |denom: &str| {
        let units = metadata.denom_units.iter();
        units
            .filter(|unit| unit.denom == denom)
            .map(|unit| unit.exponent)
            .next_back()
    };
    let (Some(own), Some(other)) = (exponent_of(denom), exponent_of(shown)) else {
        return Ok(with_denom(format_int(&bytes)?, denom));
    };
    let panic = |e: math::MathError| Stop::Fail(Fail::Panic(e.to_string()));
    let amount = LegacyDec::from_str_go(amount).map_err(|e| e.to_string())?;
    let power = LegacyDec::new(10)
        .checked_power(u64::from(own.abs_diff(other)))
        .map_err(panic)?;
    let amount = if own > other {
        amount.checked_mul(&power)
    } else {
        amount.checked_quo(&power)
    };
    let amount = amount.map_err(panic)?;
    Ok(with_denom(
        format_dec(amount.to_string().as_bytes())?,
        shown,
    ))
}

/// `durationValueRenderer.Format`.
fn format_duration(seconds: i64, nanos: i64) -> Result<String, String> {
    const MAX_SECONDS: i64 = 315_576_000_000;
    if !(-MAX_SECONDS..=MAX_SECONDS).contains(&seconds)
        || !(-999_999_999..=999_999_999).contains(&nanos)
        || seconds.signum() * nanos.signum() < 0
    {
        return Err(format!("invalid duration: {seconds}s and {nanos}ns"));
    }
    let is_negative = seconds < 0 || nanos < 0;
    let (total, nanos) = (seconds.abs(), nanos.abs());
    let (days, hours) = (total / 86_400, total / 3_600 % 24);
    let (minutes, seconds) = (total / 60 % 60, total % 60);
    let has_seconds = seconds > 0 || nanos > 0;
    let mut parts = vec![];
    let count = |n: i64, unit| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    if days > 0 {
        parts.push(count(days, "day"));
    }
    if hours > 0 || (!parts.is_empty() && (minutes > 0 || has_seconds)) {
        parts.push(count(hours, "hour"));
    }
    if minutes > 0 || (!parts.is_empty() && has_seconds) {
        parts.push(count(minutes, "minute"));
    }
    if nanos > 0 {
        let fraction = format!("{nanos:09}");
        let fraction = fraction.trim_end_matches('0');
        parts.push(format!("{seconds}.{fraction} seconds"));
    } else if seconds > 0 {
        parts.push(count(seconds, "second"));
    }
    if parts.is_empty() {
        parts.push("0 seconds".into());
    }
    let sign = if is_negative { "-" } else { "" };
    Ok(format!("{sign}{}", parts.join(", ")))
}

/// The screens in CBOR.
fn encode(screens: &[Screen]) -> Vec<u8> {
    const UINT: u8 = 0;
    const TEXT: u8 = 3;
    const ARRAY: u8 = 4;
    const MAP: u8 = 5;
    const TRUE: u8 = 0xf5;
    let mut out = vec![];
    prefix(&mut out, MAP, 1);
    prefix(&mut out, UINT, 1);
    prefix(&mut out, ARRAY, screens.len() as u64);
    for screen in screens {
        let texts = [(1, screen.title.as_bytes()), (2, &screen.content[..])];
        let texts = texts.into_iter().filter(|(_, text)| !text.is_empty());
        let count = texts.clone().count() as u64;
        let count = count + u64::from(screen.indent > 0) + u64::from(screen.is_expert);
        prefix(&mut out, MAP, count);
        for (key, text) in texts {
            prefix(&mut out, UINT, key);
            prefix(&mut out, TEXT, text.len() as u64);
            out.extend_from_slice(text);
        }
        if screen.indent > 0 {
            prefix(&mut out, UINT, 3);
            prefix(&mut out, UINT, screen.indent);
        }
        if screen.is_expert {
            prefix(&mut out, UINT, 4);
            out.push(TRUE);
        }
    }
    out
}

/// `encodePrefix`: a type and a number in as few bytes as possible.
fn prefix(out: &mut Vec<u8>, major: u8, n: u64) {
    let bytes = n.to_be_bytes();
    let (extra, len) = match n {
        0..=23 => (bytes[7], 0),
        24..=0xff => (24, 1),
        0x100..=0xffff => (25, 2),
        0x1_0000..=0xffff_ffff => (26, 4),
        _ => (27, 8),
    };
    out.push(major << 5 | extra);
    out.extend_from_slice(&bytes[8 - len..]);
}
