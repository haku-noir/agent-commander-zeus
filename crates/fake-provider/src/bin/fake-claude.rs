//! 試験用の偽の CLI。台本があれば台本で、なければ指示の中の `scenario:` で動く。

fn main() {
    acz_fake_provider::run(acz_fake_provider::Provider::Claude);
}
