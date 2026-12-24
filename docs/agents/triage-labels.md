# Triage labels

Use these GitHub labels for the five triage roles. Each role has the same
name in the skills and the tracker.

| Label | Meaning |
| --- | --- |
| `needs-triage` | A maintainer needs to evaluate the issue. |
| `needs-info` | Waiting for more information from the reporter. |
| `ready-for-agent` | Specified for an agent; check open blockers before starting. |
| `ready-for-human` | Requires human implementation. |
| `wontfix` | The project will not act on this request. |

Change a role with `gh issue edit <n> --remove-label <old> --add-label <new>`.
Track prerequisites as [issue dependencies](issue-tracker.md), not labels.
