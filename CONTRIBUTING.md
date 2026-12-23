# Contributing

Issues and pull requests are welcome in English or Indonesian.

```sh
git clone https://github.com/ilhamdean/sehatop
cd sehatop
cargo test
cargo run
```

The tests need no special hardware, no root and no network. [AGENTS.md](AGENTS.md) explains where things live and which rules the code follows.

## Another laptop

The most useful thing you can send is what your laptop reports:

```sh
for d in /sys/class/hwmon/hwmon*; do echo "$d: $(cat $d/name)"; ls $d | grep -E 'temp|fan'; done
```
