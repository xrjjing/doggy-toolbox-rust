---
name: git-commit
description: 准备、检查或执行本仓库的 Git 提交与 GitHub 推送时使用。
---

# Git 提交

1. 先读根目录 `AGENTS.md`。用 `git var GIT_AUTHOR_IDENT` 和 `git var GIT_COMMITTER_IDENT` 核对实际身份，用 `git remote -v` 核对目标。身份或目标与仓库约定不符时停止，不临时伪造作者，也不改全局配置。
2. 按可独立验证的改动分批。先说明各批范围、提交标题、目标分支和是否推送，获得明确授权后，只暂存清单内文件。
3. 按改动范围运行仓库规定的检查。每批提交前用 `git diff --cached --check`、`git diff --cached --name-status` 和暂存差异复核内容。检查失败就停下，不绕过钩子，不提交凭证或本机产物。
4. 用 `<type>(<scope>): <中文标题>` 写提交信息，范围可省略。正文只在有必要时解释原因；有对应 GitHub 议题再引用，不编造编号。
5. 汇报提交哈希和实际验证结果。获准推送时，核对远端分支的提交与本地一致；只获准提交时不推送。
