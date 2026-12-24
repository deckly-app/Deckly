# Deckly

Deckly maps actions to hardware controls. The Marketplace connects people
who publish plugins with people who install them.

## Language

### Keys and actions

**Action**:
A behavior that can be assigned to a key, provided by Deckly or a **plugin**.
Its stable ID identifies the behavior, not an individual assignment.

**Plugin**:
A separately running program that provides one or more **actions**. Different
versions of the same plugin share its plugin ID.

### Distribution

**Publisher**:
The person or organization responsible for releasing a **plugin**. A display
name alone does not establish a publisher's identity.

**Release**:
A specific version of a **plugin** made available by its **publisher**.
A release can exist without appearing in the **Marketplace**.

**Package**:
An installable archive for one **release**, which may cover multiple platforms.

**Marketplace**:
Deckly's collection of reviewed **plugin** releases. The Deckly and Community
badges distinguish the project's own plugins from those of other **publishers**.
Neither badge guarantees safety.

**Submission**:
A request to list one **release** in the **Marketplace**. Replacing the proposed
release requires a new review, even when the submission stays open.

**Registry**:
The record of **Marketplace** listings, approved **releases** and **revocations**
maintained by the project.

**Catalog**:
The published view of the **registry** that Deckly uses to find **plugins**
and offer compatible **releases**.

**Declared access**:
What a **publisher** says a **plugin** accesses and why. It describes expected
behavior, not a restriction enforced by Deckly.
_Avoid_: Granted permissions

**Revocation**:
A decision to block a particular unsafe **release**, including installed copies.
Hiding a listing from the **catalog** alone is not a revocation.

**Development plugin**:
A **plugin** linked from a local project for testing. It takes precedence over
an installed copy with the same ID while linked.
