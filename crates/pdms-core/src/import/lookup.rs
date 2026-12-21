// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 PDMS contributors
//! Finding the types, departments, people, tags and custom fields an import
//! names. Loaded once per check; values are looked up, never created.

use std::collections::HashMap;

use uuid::Uuid;

use crate::Core;
use crate::directory::{self, Department};
use crate::documents::fields::{self, FieldDef};
use crate::documents::tags;
use crate::documents::types::{self, DocumentType};
use crate::error::CoreResult;
use crate::model::UserStatus;

#[derive(Clone, Debug)]
pub struct Person {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub username: Option<String>,
    pub active: bool,
}

pub struct Lookups {
    pub types: Vec<DocumentType>,
    pub departments: Vec<Department>,
    pub people: Vec<Person>,
    /// Tag name by slug.
    pub tags: HashMap<String, String>,
    pub fields: Vec<FieldDef>,
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl Lookups {
    pub async fn load(core: &Core) -> CoreResult<Self> {
        let people = sqlx::query!(
            r#"SELECT id, display_name, email, username, status AS "status: UserStatus" FROM users"#
        )
        .fetch_all(&core.db)
        .await?
        .into_iter()
        .map(|r| Person {
            id: r.id,
            name: r.display_name,
            email: r.email,
            username: r.username,
            active: r.status == UserStatus::Active,
        })
        .collect();
        Ok(Lookups {
            types: types::list_types(&core.db).await?,
            departments: directory::list_departments(&core.db).await?,
            people,
            tags: tags::list(&core.db)
                .await?
                .into_iter()
                .map(|t| (t.slug, t.name))
                .collect(),
            fields: fields::list(&core.db).await?,
        })
    }

    /// A document type by key or by name.
    pub fn doc_type(&self, s: &str) -> Result<&DocumentType, String> {
        let found = match self.types.iter().find(|t| same(&t.key, s)) {
            Some(t) => t,
            None => {
                let by_name: Vec<_> = self.types.iter().filter(|t| same(&t.name, s)).collect();
                match by_name[..] {
                    [t] => t,
                    [] => {
                        return Err(format!(
                            "There's no document type “{}”. Use its key or name from Administration → Document types.",
                            s.trim()
                        ));
                    }
                    _ => {
                        return Err(format!(
                            "More than one document type is called “{}”. Use its key instead.",
                            s.trim()
                        ));
                    }
                }
            }
        };
        if !found.is_active {
            return Err(format!("The document type “{}” is retired.", found.name));
        }
        Ok(found)
    }

    /// A department by code or by name.
    pub fn department(&self, s: &str) -> Result<&Department, String> {
        let found = match self.departments.iter().find(|d| same(&d.code, s)) {
            Some(d) => d,
            None => {
                let by_name: Vec<_> = self
                    .departments
                    .iter()
                    .filter(|d| same(&d.name, s))
                    .collect();
                match by_name[..] {
                    [d] => d,
                    [] => {
                        return Err(format!(
                            "There's no department “{}”. Use its code or name from Administration → Departments.",
                            s.trim()
                        ));
                    }
                    _ => {
                        return Err(format!(
                            "More than one department is called “{}”. Use its code instead.",
                            s.trim()
                        ));
                    }
                }
            }
        };
        if !found.is_active {
            return Err(format!("The department “{}” is inactive.", found.name));
        }
        Ok(found)
    }

    /// A person by email address or username, who must be active.
    pub fn person(&self, s: &str) -> Result<&Person, String> {
        let found = self.people.iter().find(|p| {
            p.email.as_deref().is_some_and(|e| same(e, s))
                || p.username.as_deref().is_some_and(|u| same(u, s))
        });
        match found {
            None => Err(format!(
                "There's no account with the email address or username “{}”.",
                s.trim()
            )),
            Some(p) if !p.active => Err(format!("{} isn't an active user.", p.name)),
            Some(p) => Ok(p),
        }
    }

    /// An existing tag's name, matched as tags are (by their slug).
    pub fn tag(&self, s: &str) -> Result<String, String> {
        self.tags.get(&tags::slugify(s)).cloned().ok_or_else(|| {
            format!(
                "There's no tag “{}”. Create it first in Administration → Tags.",
                s.trim()
            )
        })
    }

    /// A custom field by key (not retired).
    pub fn field(&self, key: &str) -> Option<&FieldDef> {
        self.fields
            .iter()
            .find(|f| f.key == key.trim() && !f.is_deprecated)
    }
}
