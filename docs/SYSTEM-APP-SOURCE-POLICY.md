# AuroraOS system app source policy

AuroraOS first-party system apps are proprietary and closed source. This
applies to Files, Terminal and Aura Shell, Find, Settings, Notes, Player,
Task Manager, and future first-party system apps. It includes their
first-party implementation in shared desktop crates. Keep this source in
access-controlled development repositories, including the private AuroraOS
GitHub repository. Repository access does not grant permission to republish
first-party source.

Public or customer releases ship compiled apps as part of the OS image, not
first-party app source, source bundles, or public repository mirrors. User
guides, release notes, screenshots, and public interfaces may be distributed
without disclosing private implementation. This policy does not set the
licensing terms for the entire kernel, driver stack, or development tools.

Third-party code, codecs, fonts, and other assets retain their own licenses.
Preserve required notices and satisfy any applicable source or redistribution
obligations for shipped components. Before adding a dependency whose terms
would require publishing first-party app code, use a compatible alternative
or obtain compatible terms. A private repository does not waive third-party
license obligations.
