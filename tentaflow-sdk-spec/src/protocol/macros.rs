// =============================================================================
// File: protocol/macros.rs - internal CBOR encoding helper macros
// Purpose: one declaration per unit enum of the wire: the variant, its fixed
// wire number and its name. The macro emits the uint codec, the name lookups
// and the `META` schema entry, so codec and schema cannot drift apart.
// =============================================================================

/// Defines a Rust enum whose CBOR wire form is an unsigned integer.
///
/// `Variant = n => "name"`: `n` is the wire number, fixed forever (append-only,
/// see `wire-numbers.lock`); `name` stays for logs, the browser projection
/// and generated SDKs. Decode accepts only a known number - a text form or an
/// unknown number is an error.
#[macro_export]
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($variant:ident = $number:literal => $literal:literal),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant,)+
        }

        impl $name {
            pub const META: $crate::protocol::ui::schema::EnumMeta =
                $crate::protocol::ui::schema::EnumMeta {
                    name: stringify!($name),
                    variants: &[$($crate::protocol::ui::schema::EnumVariantMeta {
                        rust_name: stringify!($variant),
                        name: $literal,
                        number: $number,
                    },)+],
                };

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $literal,)+
                }
            }

            pub const fn number(self) -> u16 {
                match self {
                    $(Self::$variant => $number,)+
                }
            }

            // A repeated number or name is a compile error, not a shadowed arm.
            #[deny(unreachable_patterns)]
            pub const fn from_number(number: u16) -> Option<Self> {
                match number {
                    $($number => Some(Self::$variant),)+
                    _ => None,
                }
            }

            #[deny(unreachable_patterns)]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $($literal => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl<C> ::minicbor::Encode<C> for $name {
            fn encode<W: ::minicbor::encode::Write>(
                &self,
                e: &mut ::minicbor::Encoder<W>,
                _ctx: &mut C,
            ) -> ::core::result::Result<(), ::minicbor::encode::Error<W::Error>> {
                e.u16(self.number())?;
                Ok(())
            }
        }

        impl<'b, C> ::minicbor::Decode<'b, C> for $name {
            fn decode(
                d: &mut ::minicbor::Decoder<'b>,
                _ctx: &mut C,
            ) -> ::core::result::Result<Self, ::minicbor::decode::Error> {
                let number = d.u16()?;
                Self::from_number(number).ok_or_else(|| {
                    ::minicbor::decode::Error::message(concat!(
                        "unknown ",
                        stringify!($name),
                        " number"
                    ))
                })
            }
        }
    };
}

/// Declares the wire numbers of a tagged union whose `Encode`/`Decode` are
/// written by hand over `protocol::wire_union`.
///
/// `Variant = d => "name" { field = key: "wire", ... }`: `d` is the value of
/// key 0, `key` the field's map key (from 1, increasing in declaration
/// order); both are fixed forever (`wire-numbers.lock`). A field whose wire
/// starts with `Option<` is optional; `=> "default"` documents the value an
/// absent field decodes to. Emits `Type::META` and the module `$consts` with
/// `$consts::Variant` (the discriminant, `u16`) and `$consts::Variant::field`
/// (the key, `u8`) for the codec.
#[macro_export]
macro_rules! wire_union_meta {
    (
        $name:ident => $consts:ident {
            $($variant:ident = $disc:literal => $vname:literal $({
                $($field:ident = $key:literal : $wire:literal $(=> $default:literal)?),* $(,)?
            })?),+ $(,)?
        }
    ) => {
        impl $name {
            pub const META: $crate::protocol::ui::schema::UnionMeta =
                $crate::protocol::ui::schema::UnionMeta {
                    name: stringify!($name),
                    variants: &[$($crate::protocol::ui::schema::VariantMeta {
                        rust_name: stringify!($variant),
                        name: $vname,
                        discriminant: $disc,
                        fields: &[$($($crate::protocol::ui::schema::FieldMeta {
                            key: $key,
                            name: stringify!($field),
                            wire: $wire,
                            required: !$crate::protocol::wire_union::is_optional_wire($wire),
                            // The first element is the declared default, if any.
                            default: [$(Some($default),)? None][0],
                        },)*)?],
                    },)+],
                };
        }

        #[allow(non_upper_case_globals, non_snake_case)]
        pub(crate) mod $consts {
            $(
                pub const $variant: u16 = $disc;
                pub mod $variant {
                    $($(pub const $field: u8 = $key;)*)?
                }
            )+
        }

        const _: () = {
            $crate::protocol::wire_union::check_discriminants(&[$($disc),+]);
            $($crate::protocol::wire_union::check_keys(&[$($($key),*)?]);)+
        };
    };
}
