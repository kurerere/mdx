use crate::i18n::Language;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StarterTemplate {
    MeetingNotes,
    TechnicalSpec,
    DailyNote,
    ProjectReadme,
}

impl StarterTemplate {
    pub const ALL: &'static [Self] = &[
        Self::MeetingNotes,
        Self::TechnicalSpec,
        Self::DailyNote,
        Self::ProjectReadme,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::MeetingNotes => "meeting-notes",
            Self::TechnicalSpec => "technical-spec",
            Self::DailyNote => "daily-note",
            Self::ProjectReadme => "project-readme",
        }
    }

    pub const fn file_stem(self) -> &'static str {
        self.id()
    }

    pub const fn title(self, lang: Language) -> &'static str {
        match (self, lang) {
            (Self::MeetingNotes, Language::En) => "Meeting Notes",
            (Self::MeetingNotes, Language::Zh) => "会议纪要",
            (Self::TechnicalSpec, Language::En) => "Technical Spec",
            (Self::TechnicalSpec, Language::Zh) => "技术方案",
            (Self::DailyNote, Language::En) => "Daily Note",
            (Self::DailyNote, Language::Zh) => "每日笔记",
            (Self::ProjectReadme, Language::En) => "Project README",
            (Self::ProjectReadme, Language::Zh) => "项目 README",
        }
    }

    pub const fn description(self, lang: Language) -> &'static str {
        match (self, lang) {
            (Self::MeetingNotes, Language::En) => "Agenda, decisions, and action items",
            (Self::MeetingNotes, Language::Zh) => "议程、结论与待办事项",
            (Self::TechnicalSpec, Language::En) => "Overview, design, and rollout plan",
            (Self::TechnicalSpec, Language::Zh) => "背景、架构设计与发布计划",
            (Self::DailyNote, Language::En) => "Priorities, notes, and follow-ups",
            (Self::DailyNote, Language::Zh) => "今日重点、记录与跟进",
            (Self::ProjectReadme, Language::En) => "Features, setup, and usage guide",
            (Self::ProjectReadme, Language::Zh) => "特性说明、快速开始与使用指南",
        }
    }

    pub const fn markdown(self, lang: Language) -> &'static str {
        match (self, lang) {
            (Self::MeetingNotes, Language::En) => concat!(
                "# Meeting Notes\n\n",
                "- **Date:** YYYY-MM-DD\n",
                "- **Attendees:** \n",
                "- **Facilitator:** \n\n",
                "## Agenda\n\n",
                "- Topic 1\n",
                "- Topic 2\n\n",
                "## Discussion Notes\n\n",
                "- Key point or context\n\n",
                "## Decisions\n\n",
                "- Decision summary\n\n",
                "## Action Items\n\n",
                "- [ ] Follow up on open questions\n",
                "- [ ] Share notes with the team\n",
            ),
            (Self::MeetingNotes, Language::Zh) => concat!(
                "# 会议纪要\n\n",
                "- **日期：** YYYY-MM-DD\n",
                "- **参会人：** \n",
                "- **主持人：** \n\n",
                "## 会议议程\n\n",
                "- 议题一\n",
                "- 议题二\n\n",
                "## 讨论记录\n\n",
                "- 核心观点与背景说明\n\n",
                "## 会议结论\n\n",
                "- 明确的决策事项\n\n",
                "## 待办事项\n\n",
                "- [ ] 跟进待确认问题\n",
                "- [ ] 同步纪要给相关成员\n",
            ),
            (Self::TechnicalSpec, Language::En) => concat!(
                "# Technical Specification\n\n",
                "## Overview\n\n",
                "Briefly describe the problem, context, and proposed solution.\n\n",
                "## Goals & Non-Goals\n\n",
                "- **Goals:** What this design delivers\n",
                "- **Non-Goals:** What is explicitly out of scope\n\n",
                "## Proposed Design\n\n",
                "Outline architecture, data structures, and key flows.\n\n",
                "## Alternatives Considered\n\n",
                "- Option A: Trade-offs\n",
                "- Option B: Trade-offs\n\n",
                "## Rollout & Testing\n\n",
                "- [ ] Add unit and integration tests\n",
                "- [ ] Verify edge cases and migration path\n",
                "- [ ] Document user-facing changes\n",
            ),
            (Self::TechnicalSpec, Language::Zh) => concat!(
                "# 技术方案\n\n",
                "## 背景与目标\n\n",
                "简要说明要解决的问题、上下文与核心思路。\n\n",
                "## 范围界定\n\n",
                "- **目标：** 本次方案要交付的能力\n",
                "- **非目标：** 明确不在本期范围内的内容\n\n",
                "## 详细设计\n\n",
                "说明架构划分、数据结构与关键流程。\n\n",
                "## 备选方案\n\n",
                "- 方案 A：优缺点分析\n",
                "- 方案 B：优缺点分析\n\n",
                "## 测试与发布\n\n",
                "- [ ] 补充单元测试与集成测试\n",
                "- [ ] 验证边界条件与兼容性\n",
                "- [ ] 更新相关使用文档\n",
            ),
            (Self::DailyNote, Language::En) => concat!(
                "# Daily Note\n\n",
                "## Top Priorities\n\n",
                "- [ ] Priority 1\n",
                "- [ ] Priority 2\n",
                "- [ ] Priority 3\n\n",
                "## Notes & Log\n\n",
                "- \n\n",
                "## Follow-ups\n\n",
                "- [ ] Review open tasks for tomorrow\n",
            ),
            (Self::DailyNote, Language::Zh) => concat!(
                "# 每日笔记\n\n",
                "## 今日重点\n\n",
                "- [ ] 重点事项一\n",
                "- [ ] 重点事项二\n",
                "- [ ] 重点事项三\n\n",
                "## 记录与想法\n\n",
                "- \n\n",
                "## 后续跟进\n\n",
                "- [ ] 整理明日待办事项\n",
            ),
            (Self::ProjectReadme, Language::En) => concat!(
                "# Project Name\n\n",
                "A concise description of what this project does and why it exists.\n\n",
                "## Features\n\n",
                "- Feature one\n",
                "- Feature two\n\n",
                "## Getting Started\n\n",
                "```bash\n",
                "# Install dependencies and run\n",
                "```\n\n",
                "## Usage\n\n",
                "Explain the primary workflow or commands.\n\n",
                "## Checklist\n\n",
                "- [ ] Add installation instructions\n",
                "- [ ] Add examples or screenshots\n",
                "- [ ] Add license details\n",
            ),
            (Self::ProjectReadme, Language::Zh) => concat!(
                "# 项目名称\n\n",
                "一句话概括项目的核心用途与价值。\n\n",
                "## 主要特性\n\n",
                "- 特性一\n",
                "- 特性二\n\n",
                "## 快速开始\n\n",
                "```bash\n",
                "# 安装依赖并启动项目\n",
                "```\n\n",
                "## 使用说明\n\n",
                "介绍常见使用方式或核心命令。\n\n",
                "## 文档清单\n\n",
                "- [ ] 补充安装与环境要求\n",
                "- [ ] 补充示例或截图\n",
                "- [ ] 补充许可证信息\n",
            ),
        }
    }
}
