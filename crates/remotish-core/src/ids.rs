//! Fasta GUID:er i det kompatibla lagringsschemat (rotmappar, grupper och inställningsobjekt som
//! formatet förutsätter).

use crate::NodeType;
use uuid::{Uuid, uuid};

pub const ROOT_CONNECTIONS: Uuid = uuid!("A49EC8A7-829D-4F7B-93CC-45212E2C2A0C");
pub const ROOT_CREDENTIALS: Uuid = uuid!("16C28A47-16AD-42B9-85BA-9DE886E1A1C9");
pub const ROOT_APPLICATIONS: Uuid = uuid!("547F8066-BB00-45C0-85B7-98B4F73B9477");
pub const ROOT_FAVORITES: Uuid = uuid!("DD8F83D8-5F59-4F4D-A164-71D47FD8ABF2");
pub const ROOT_LAYOUTS: Uuid = uuid!("04AE86D2-0F6D-4CF4-BE65-9EA5F544268B");
pub const ROOT_VIEWS: Uuid = uuid!("C731E69F-B2A1-4523-BE4C-5797C1226022");

pub const ADMINISTRATORS_GROUP: Uuid = uuid!("09ED9A5C-F077-4D24-B8BD-451857654655");

/// Det globala inställningsobjektet i lagringsformatet; bär bl.a.
/// blocket med behörighetsinställningar (`security::PERMISSIONS_SETTINGS`).
pub const GLOBAL_SETTINGS_ITEM: Uuid = uuid!("1BF121C1-EFC4-4851-9407-D652D3B7C5BF");

/// Rad i `ItemProperties` som troligen håller schemaversionen (behålls av `ClearAll`). Antagande.
pub const SCHEMA_VERSION_PROPERTY: Uuid = uuid!("1E6F572A-EAB2-446D-826A-A55B4CE92963");

/// Nodtyp → GUID. Mapptyperna är bekräftade via `Initialize.sql`; övriga är ordningsmatchade
/// och ska verifieras mot en riktig databas.
pub const NODE_TYPES: [(NodeType, Uuid); 16] = [
    (NodeType::Settings, uuid!("0CD67BEB-4A79-48AE-8519-E6D4738D7CB2")),
    (NodeType::FolderConnections, uuid!("09EDDA48-3DD6-42D6-861C-9D34ED72497D")),
    (NodeType::Connection, uuid!("6571EF77-59AE-4D4F-ABA4-C76082BF2508")),
    (NodeType::Session, uuid!("715E484C-AB9E-46FA-A514-EEE1587CE07F")),
    (NodeType::FolderApplications, uuid!("0BC4CB7E-1F94-438F-9777-628A28260BD1")),
    (NodeType::Application, uuid!("DBC876E6-34A8-4075-A5B9-7864234B4A90")),
    (NodeType::FolderCredentials, uuid!("06952E90-F9E1-4243-BA07-632C56AB05DC")),
    (NodeType::Credential, uuid!("72F55479-7311-4DA2-8505-4242E4CB4F1B")),
    (NodeType::KeyFile, uuid!("AE7E3308-A952-40F6-B980-3A32BDB9E383")),
    (NodeType::FolderFavorites, uuid!("0C754856-E7D5-4620-8EED-DBC9279956D1")),
    (NodeType::FavoritesLink, uuid!("DF42DE32-199D-4E38-82C6-2AB91C75A088")),
    (NodeType::FolderLink, uuid!("B995EC50-AB16-47AB-BD27-4925C2A3338B")),
    (NodeType::FolderLayouts, uuid!("FD701679-E848-4A6A-8990-27F3094AD72B")),
    (NodeType::Layout, uuid!("5CF03F7B-9EC7-42AB-8A0E-1FCE8F7F4547")),
    (NodeType::FolderViews, uuid!("4C519A1D-D9D5-465E-B249-5AB1579B3BB2")),
    (NodeType::View, uuid!("D90A74AF-BF78-4A24-AD86-E223562101B4")),
];
