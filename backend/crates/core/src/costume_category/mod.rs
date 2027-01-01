// SPDX-License-Identifier: AGPL-3.0
// Copyright (C) 2026-2027 Breakdown RS Contributors

//! CostumeCategory domain — a season-scoped, user-editable vocabulary of part
//! types (Oberteil, Schuhe, …) used to categorise `CostumeDetail`s.

pub mod aggregate;
pub mod commands;
pub mod error;
pub mod events;
pub mod ports;
pub mod views;

pub use aggregate::CostumeCategoryAggregate;
pub use commands::{
    ArchiveCostumeCategory, CreateCostumeCategory, RenameCostumeCategory, ReorderCostumeCategory,
};
pub use error::CostumeCategoryError;
pub use events::CostumeCategoryEvent;
pub use ports::{CostumeCategoryCommands, CostumeCategoryRepository};
pub use views::CostumeCategoryView;
