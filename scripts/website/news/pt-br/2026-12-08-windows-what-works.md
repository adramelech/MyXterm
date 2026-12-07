---
title: "Cliente SSH grátis no Windows: MyXterm 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0, um cliente SSH grátis com SFTP para Windows 10 e 11: MSI, zip ou Scoop, abas de PowerShell e WSL, RDP e o que ainda não foi testado.
image: assets/os/windows-hosts-dark.png
image_alt: A página Hosts no Windows 11 com sessões salvas marcadas como PROD, STG e LAB, tema escuro.
image_caption: Windows 11, 6 de dezembro de 2026. Hosts de demonstração em endereços de documentação.
source: c871430e8463
---

O MyXterm 0.1.0 é um cliente SSH grátis e de código aberto, com navegador SFTP, para Windows 10 e 11 em PCs x64. Este post é a versão curta: o que funciona, como instalar e o que ainda não testamos. Tudo em detalhe, das abas WSL às portas COM, está no novo guia [MyXterm no Windows](/articles/myxterm-on-windows).

## Instalação

- **Instalador:** o `.msi` instala para todos os usuários em `C:\Program Files\MyXterm` e atualiza no mesmo lugar. Para uma instalação silenciosa: `msiexec /i <file>.msi /qn`.
- **Portátil:** o `.zip` não precisa de instalador nem de direitos de administrador. Sessões, configurações e hosts confiáveis ficam em uma pasta `data` ao lado do `myxterm.exe`, então ele roda até de um pen drive.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, depois `scoop install myxterm/myxterm`.
- **Microsoft Store:** enviado em 4 de dezembro e ainda em certificação.

Os arquivos para Windows ainda não têm assinatura de código, então o SmartScreen mostra "O Windows protegeu seu computador". Confira o arquivo com o `SHA256SUMS`, depois clique em **Mais informações** e em **Executar assim mesmo**. Todos os arquivos estão na [página de download](/download-windows).

## O que funciona

- **Abas locais:** PowerShell 7 ou Windows PowerShell por padrão; cmd, Git Bash, MSYS2, Cygwin e toda distribuição WSL no seletor de shell.
- **SSH:** o motor integrado por padrão, porque o cliente OpenSSH do Windows não consegue compartilhar uma conexão entre painéis; o OpenSSH do sistema pode ser escolhido por sessão. As chaves de host são verificadas na primeira conexão e guardadas no mesmo arquivo `known_hosts` do OpenSSH.
- **Files e Commander:** SFTP ao lado do terminal, na mesma conexão, e uma cópia em dois painéis entre o PC e o servidor.
- **Remote Desktop** em uma aba (ainda experimental), ou na Conexão de Área de Trabalho Remota, se você preferir. O VNC abre no seu visualizador VNC; uma aba VNC integrada está no [roadmap](/roadmap). Consoles seriais em portas COM.
- **Senhas** no Gerenciador de Credenciais do Windows, nunca em um arquivo.
- **Atalhos** com Ctrl+Shift, como no Windows Terminal. Caracteres do AltGr, como @ e {, funcionam nos terminais.

Cada versão desde a 0.1.0-rc.1 foi testada à mão no Windows 11 e no Windows Server 2022 antes de ser publicada, incluindo SSH, SFTP e Remote Desktop. No release candidate 5 isso cobriu o instalador, abas de PowerShell e cmd, divisões, SSH com chave, SFTP, um encaminhamento de porta e um proxy SOCKS. Estas capturas de tela são do Windows 11 em 6 de dezembro, com SSH para o próprio PC:

![Dois painéis do PowerShell em uma aba, cada um marcado LOCAL](/assets/os/windows-terminal-split-dark.png)
![Cartão de nova chave de host com a impressão digital SHA256 e os botões Trust and save, Trust once e Cancel](/assets/os/windows-hostkey-dark.png)
![Um terminal SSH com o painel Files (SFTP) ao lado](/assets/os/windows-files-dark.png)
![Commander: este PC e o servidor lado a lado, com uma cópia verificada](/assets/os/windows-commander-dark.png)
![Fechar uma aba PROD pede confirmação antes](/assets/os/windows-prod-strip-dark.png)

## Limitações conhecidas

- Ainda sem assinatura de código e sem build para ARM64.
- Ainda não testado à mão no Windows: serial com um adaptador real, encaminhamento X11, escala de tela de 125 % e 150 %, e a atualização de dentro do app.
- Atalhos com Shift e uma tecla de pontuação seguem o layout americano: no layout alemão, Ctrl+Shift+, não abre o Settings.

## Conte para nós

Encontrou um problema, ou algo que funciona diferente no seu PC? Abra uma [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) ou uma [issue](https://github.com/adramelech/MyXterm/issues). A maioria das correções sai em horas ou dias.
