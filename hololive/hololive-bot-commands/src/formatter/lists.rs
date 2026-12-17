use hololive_shared::contracts::alarm::{AlarmKind, CelebrationKind};
use hololive_shared::member::Member;
use hololive_shared::messagestrings;
use hololive_shared::template::{self as view, TemplateKey};

use super::{Reply, count};
use crate::templateview;

const OTHER_GROUP: &str = "기타";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlarmListEntry {
    pub member_name: String,
    pub kinds: Vec<AlarmKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarEntry<'a> {
    pub member: &'a Member,
    pub day: u8,
    pub kind: CelebrationKind,
    pub ordinal: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectoryGroup {
    pub group_name: String,
    pub members: Vec<DirectoryEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub primary_name: String,
    pub secondary_name: String,
}

const fn all_kinds(kinds: &[AlarmKind]) -> bool {
    kinds.is_empty() || kinds.len() == AlarmKind::SUBSCRIBABLE.len()
}

fn calendar_days(month: u8, entries: &[CalendarEntry<'_>]) -> Vec<view::CalendarDay> {
    let mut days: Vec<view::CalendarDay> = Vec::new();
    for entry in entries {
        let day = i64::from(entry.day);
        if days.last().is_none_or(|last| last.day != day) {
            days.push(view::CalendarDay {
                month: i64::from(month),
                day,
                entries: Vec::new(),
            });
        }
        if let Some(last) = days.last_mut() {
            last.entries.push(view::CalendarEntry {
                name: entry.member.display_name().to_owned(),
                is_birthday: entry.kind == CelebrationKind::Birthday,
                years: entry.ordinal,
            });
        }
    }
    days
}

fn directory_entry(entry: &DirectoryEntry) -> Option<view::DirectoryEntry> {
    let primary = entry.primary_name.trim();
    let secondary = entry.secondary_name.trim();
    if primary.is_empty() && secondary.is_empty() {
        return None;
    }
    Some(view::DirectoryEntry {
        primary: primary.to_owned(),
        secondary: secondary.to_owned(),
        show_both: !primary.is_empty()
            && !secondary.is_empty()
            && primary.to_lowercase() != secondary.to_lowercase(),
    })
}

fn directory_group(group: &DirectoryGroup) -> Option<view::DirectoryGroup> {
    let members: Vec<view::DirectoryEntry> =
        group.members.iter().filter_map(directory_entry).collect();
    if members.is_empty() {
        return None;
    }
    let name = group.group_name.trim();
    Some(view::DirectoryGroup {
        group_name: if name.is_empty() { OTHER_GROUP } else { name }.to_owned(),
        members,
    })
}

impl Reply<'_> {
    fn alarm_types_label(self, kinds: &[AlarmKind]) -> String {
        let strings = &self.formatter.strings;
        if all_kinds(kinds) {
            return strings.text(messagestrings::ALARM_TYPE_ALL).to_owned();
        }
        kinds
            .iter()
            .map(|kind| {
                strings
                    .lookup(messagestrings::NAMESPACE_ALARM_TYPE, kind.label())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join("+")
    }

    pub async fn alarm_added(self, member_name: &str, added: bool) -> String {
        let context = view::AlarmAdded {
            member_name: member_name.to_owned(),
            added,
            prefix: self.formatter.prefix.clone(),
        };
        self.render_or_failure(TemplateKey::CmdAlarmAdded, &context)
            .await
    }

    pub async fn alarm_removed(self, member_name: &str, removed: bool) -> String {
        let context = view::AlarmRemoved {
            member_name: member_name.to_owned(),
            removed,
        };
        self.render_or_failure(TemplateKey::CmdAlarmRemoved, &context)
            .await
    }

    pub async fn alarm_list(self, alarms: &[AlarmListEntry]) -> String {
        let alarms: Vec<view::AlarmListEntry> = alarms
            .iter()
            .map(|alarm| view::AlarmListEntry {
                member_name: alarm.member_name.clone(),
                types_label: if all_kinds(&alarm.kinds) {
                    String::new()
                } else {
                    self.alarm_types_label(&alarm.kinds)
                },
            })
            .collect();
        let fold = templateview::should_fold_items(alarms.len());
        let context = view::AlarmList {
            count: count(alarms.len()),
            prefix: self.formatter.prefix.clone(),
            alarms,
        };
        self.render_response(TemplateKey::CmdAlarmList, &context, fold)
            .await
    }

    pub async fn alarm_cleared(self, cleared: usize) -> String {
        let context = view::AlarmCleared {
            count: count(cleared),
        };
        self.render_or_failure(TemplateKey::CmdAlarmCleared, &context)
            .await
    }

    pub async fn ambiguous_members(self, candidates: &[Member], command_example: &str) -> String {
        let context = view::AmbiguousMember {
            prefix: self.formatter.prefix().to_owned(),
            command_example: command_example.to_owned(),
            first_name: candidates
                .first()
                .map_or_else(String::new, Member::qualified_name),
            candidates: candidates
                .iter()
                .zip(1..)
                .map(|(member, index)| view::AmbiguousCandidate {
                    index,
                    name: format!("{} ({})", member.display_name(), member.org()),
                })
                .collect(),
        };
        self.render_or_failure(TemplateKey::CmdAmbiguousMember, &context)
            .await
    }

    pub async fn calendar(self, month: u8, year: i32, entries: &[CalendarEntry<'_>]) -> String {
        let days = calendar_days(month, entries);
        let total: usize = days.iter().map(|day| day.entries.len()).sum();
        let context = view::Calendar {
            year: i64::from(year),
            month: i64::from(month),
            count: count(total),
            days,
        };
        self.render_response(
            TemplateKey::CmdCalendar,
            &context,
            templateview::should_fold_items(total),
        )
        .await
    }

    pub async fn member_directory(self, groups: &[DirectoryGroup], total: i64) -> String {
        let groups: Vec<view::DirectoryGroup> = groups.iter().filter_map(directory_group).collect();
        let shown: usize = groups.iter().map(|group| group.members.len()).sum();
        let context = view::MemberDirectory {
            total: if total <= 0 {
                total + count(shown)
            } else {
                total
            },
            groups,
        };
        self.render_response(
            TemplateKey::CmdMemberDirectory,
            &context,
            templateview::should_fold_items(shown),
        )
        .await
    }
}
