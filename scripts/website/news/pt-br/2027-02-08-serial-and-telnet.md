---
title: Consoles seriais e Telnet para equipamentos de rede
slug: serial-and-telnet
publish: 2027-02-08
summary: Sessões seriais com descoberta de portas, predefinições por fabricante e Send BREAK, e um cliente Telnet cuja faixa sempre diz que não há criptografia.
source: 1bc9142df50c
---

Nem tudo fala SSH. Consoles fora de banda, switches recém-tirados da caixa e equipamentos de laboratório ainda precisam de cabo serial ou Telnet. Os dois tipos de sessão chegaram ao MyXterm em 27 de novembro de 2026 ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)).

## Serial

Crie uma sessão, escolha o bloco Serial, e o editor lista as portas que encontrar. Em adaptadores USB, ele mostra os ids de fabricante e produto e o nome do produto. Refresh procura de novo. No macOS só os dispositivos `/dev/cu.*` aparecem, que são os que você quer para conexões de saída.

As configurações da linha:

- velocidade de 9600 a 115200, ou um valor personalizado;
- bits de dados, paridade e bits de parada;
- controle de fluxo: nenhum, RTS/CTS ou XON/XOFF.

Há predefinições para consoles Cisco, Juniper, Arista e FortiGate (9600 8N1), cada uma com link para a documentação do fabricante, e uma duração de BREAK (250 ms por padrão). Send BREAK fica na faixa de identidade e em ⌘⌥B (Ctrl+Shift+Alt+B no Windows e no Linux), para os momentos em que você precisa do ROMMON ou de um boot loader.

Erros terminam em um estado DISCONNECTED claro em vez de travar: a porta está ocupada, falta permissão (no Linux, a mensagem aponta para o grupo `dialout`) ou o adaptador foi desconectado. No Unix, o leitor espera em `poll(2)` sem timer, então um console ocioso não acorda a CPU periodicamente.

## Telnet

Sessões Telnet recebem host e porta (23 por padrão) e negociam as opções habituais: suppress go-ahead, echo, tipo de terminal, tamanho da janela e binário. O motor foi escrito de forma que a negociação não pode entrar em loop. A faixa de identidade diz TELNET · unencrypted em todo painel Telnet, e a dica da árvore diz "Telnet · not encrypted" por extenso.

Os dois tipos rodam no mesmo motor de terminal que todo o resto ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)): uma thread de leitura com um buffer fixo, uma fila de escrita limitada e a conexão feita fora da thread da interface. Eles ganham a barra de reconexão no próprio painel quando a linha cai ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)), e o log de sessão também funciona neles.

## Testado contra o quê?

O código serial foi testado em um par de pseudoterminais: entrada e saída, fechamento, desconexão e BREAK. Ele **não** foi verificado em hardware USB real ainda, assim como a releitura das configurações da linha, o recebimento de BREAK e a execução no Windows e no Linux. O Windows também acorda o leitor a cada 500 ms em vez de esperar sem timer.

O cliente Telnet foi testado contra seis serviços Telnet públicos em 28 de novembro, e um bug de negociação foi encontrado e corrigido. Isso ganha uma publicação própria em seguida. Tudo isso é o estado em 28 de novembro de 2026, antes de qualquer teste com dispositivos Cisco ou Juniper reais ou com servidores de console; a [página de recursos](/features) mostra o estado atual. Status: SER-001 e PROTO-001 no [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
