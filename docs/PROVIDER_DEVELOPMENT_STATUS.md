# Development status: configurable providers

This development branch ports the public MIT protocol/UI work from INKT-love/SayHand onto Lenfaa/SayHand's official main at 37a518619571ff2c73ad485976dcb40f43b9d9e5.

Upstream contributions reused, with credit to INKT-love and original author Lenfaa:
- https://github.com/INKT-love/SayHand/commit/fdc1d4ab228ab40ec12e96b233d9ef698a21187f (protocol conversion)
- https://github.com/INKT-love/SayHand/commit/cff2020521be885b5f82b4ba659d7acd68b3a7ca (third-party account settings)

Changes here add an explicit configured service tier, propagate it for supported wire protocols, and isolate UI-managed credential entries by canonical provider name and endpoint URL. Changing destinations requires re-entering the relevant credential. A model-list check does not prove that inference, tool use or vision is supported.

Validation performed: 13/13 JavaScript DOM tests passed; git diff --check passed. Rust and Windows-native end-to-end compilation, credential storage, microphone behavior and real provider calls still require validation. This is a development branch, not a released binary.
