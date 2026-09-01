# 📖 Pendrive Virtual (v3.0)

## 1. Visão Geral

O **Pendrive Virtual** é uma aplicação para Linux desenvolvida em **Rust** com interface gráfica reativa em **Iced** que cria e emula unidades USB de armazenamento em massa (*Mass Storage Gadget*) diretamente em nível de kernel via **ConfigFS** e **dummy_hcd**.

O sistema permite:

* Criar imagens de disco pré-alocadas de diferentes tamanhos (de 512 MB a 64 GB) formatadas em **EXT4**, **FAT32** ou **exFAT** com permissões de usuário ajustadas automaticamente.


* Monitorar e listar em tempo real imagens compatíveis (`.img`, `.iso`, `.bin`) presentes no diretório da aplicação via sistema de notificações (*Watchdog* nativo).


* Inspecionar o tamanho real em disco e o tamanho virtual de cada imagem de forma nativa e instantânea em Rust via metadados Unix (eliminando a dependência do `qemu-img`).


* Conectar múltiplas imagens simultaneamente como unidades independentes (**Multi-LUN / Multi-Drive**).


* Configurar individualmente modos de operação avançados por imagem: **Somente Leitura (RO)** e emulação de **Drive Óptico (CD-ROM)**.


* Recuperar espaço físico ocupado por arquivos deletados através de rotinas de descarte de blocos (`fstrim` / preenchimento de zeros) e *hole-punching* (`fallocate -d`) com barra de progresso.


* Montar e desmontar individualmente ou em lote com sincronização dinâmica em tempo de execução.


* Personalizar descritores USB (VID, PID, Fabricante, Produto e Serial) através de um painel de configurações integrado.



---

## 2. Requisitos e Dependências do Sistema

### Módulos do Kernel Linux

* `dummy_hcd` (emulador de controladora USB Host/Device)


* `libcomposite` e `configfs` (configuração dinâmica de USB Gadgets)



### Utilitários do Sistema

* `pkexec` (Polkit) para elevação única de privilégios na inicialização.


* `fallocate` (alocação rápida de espaço em disco e *hole-punching* para arquivos esparsos).


* `fstrim` / `dd` (otimização e liberação de blocos vazios).
* `mkfs.ext4`, `mkfs.vfat`, `mkfs.exfat` (formatação de sistemas de arquivos suportados).



---

## 3. Manual de Utilização da Interface

### 3.1. Autenticação e Inicialização

1. Ao abrir o aplicativo, o sistema solicita a senha de administrador (Polkit) uma única vez.


2. Uma sessão persistente em segundo plano (`RootSession`) é iniciada para processar todas as chamadas privilegiadas sem exibir novos diálogos durante o uso.


3. A interface Iced continua rodando no espaço de usuário comum, garantindo compatibilidade total com Wayland e X11.

---

### 3.2. Criando um Novo Pendrive Virtual

1. No bloco superior **"Criar novo Pendrive"**, selecione o tamanho desejado (*512M, 1G, 2G, 4G, 8G, 16G, 32G ou 64G*) e o sistema de arquivos (**EXT4**, **FAT32** ou **exFAT**).


2. Clique no botão **`Criar`**.


3. Na janela de diálogo assíncrona, confirme o diretório e o nome do arquivo (`.img`).


4. O arquivo será criado via `fallocate`, formatado com o sistema de arquivos escolhido, terá suas permissões ajustadas para o usuário atual e será adicionado à lista automaticamente.



---

### 3.3. Cards de Imagens e Montagem

1. A lista exibe cada imagem encontrada no diretório em formato de **Card individual**, contendo nome, uso de disco `(Tamanho Real / Tamanho Virtual)` e controles dedicados.


2. Antes de montar, configure o comportamento da unidade caso necessário:


* **`RO` (Read-Only):** Trava a unidade contra qualquer gravação (ideal para espetar em máquinas desconhecidas ou infectadas).


* **`CD` (CD-ROM):** Emula um drive óptico SCSI (essencial para compatibilidade de boot de imagens ISO).




3. Clique no botão verde **`Montar`** no card desejado. O card assumirá um **fundo verde suave com borda destacada** e a tag `[MONTADO]`.


4. O sistema criará a **LUN** correspondente em `/sys/kernel/config/usb_gadget/pendrive` com os sinalizadores configurados e acionará o driver `dummy_udc.0`.



---

### 3.4. Otimização e Exclusão de Imagens

* **Otimizar Espaço:** Em uma imagem desmontada, clique em **`Otimizar`**. O aplicativo executará o descarte/zeramento dos blocos livres e aplicará `fallocate -d` para recuperar o espaço físico no disco do host, acompanhado de uma barra de progresso em tempo real.


* **Excluir Arquivo:** Clique no botão vermelho **`Excluir`**. Uma janela modal de confirmação será exibida para evitar exclusões acidentais.



---

### 3.5. Gerenciamento Global e Painel USB

* **Desmontar uma unidade específica:** Clique no botão vermelho **`Desmontar`** no card ativo. O gadget será reconfigurado mantendo as demais unidades operantes.


* **Desmontar tudo:** Clique no botão **`Desmontar Tudo`** para desconectar simultaneamente todas as mídias e limpar a estrutura do gadget no kernel.


* **Atualizar lista:** Clique em **`Atualizar`** para forçar um reescaneamento manual (embora o monitoramento de arquivos ocorra automaticamente via *Watchdog*).


* **Painel USB (VID/PID):** Clique em **`[+] Configs USB`** para expandir o painel e customizar *Vendor ID*, *Product ID*, *Serial*, *Fabricante* e *Nome do Produto*.



---

## 4. Arquitetura e Funcionamento Interno

### 4.1. Concorrência e Arquitetura Reativa (Iced)

* A interface utiliza o padrão **The Elm Architecture (TEA)** gerenciado pelo framework **Iced** em modo escuro nativo (`Theme::Dark`).


* Operações de I/O, diálogos de arquivos (`rfd::AsyncFileDialog`) e execuções de comandos rodam de forma não-bloqueante via **`iced::Task`** e **`iced::Subscription`**, mantendo a interface fluida.


* O sistema de arquivos local é monitorado em segundo plano pela crate `notify`, emitindo mensagens assíncronas para atualizar a lista sempre que arquivos forem adicionados, alterados ou removidos.



### 4.2. Estrutura do Gadget USB (ConfigFS)

A aplicação manipula o subsistema USB Gadget com os seguintes descritores padrão (customizáveis na UI):

* **Vendor ID (idVendor):** `0x1d6b` (Linux Foundation)


* **Product ID (idProduct):** `0x0104` (Multifunction Composite Gadget)


* **Product String:** `Virtual Multi-Drive`

* **Função:** `mass_storage.usb0` com LUNs dinâmicas (`lun.0`, `lun.1`, ...), com suporte dinâmico aos atributos `ro`, `cdrom` e `removable = 1`.



---

## 5. Diagnóstico de Problemas (Troubleshooting)

| Sintoma / Erro | Possível Causa | Solução |
| --- | --- | --- |
| **"Autenticacao root cancelada ou recusada"** | O diálogo do Polkit foi cancelado ou o agente gráfico não está ativo. | Insira a senha correta na inicialização ou inicie um agente Polkit (`polkit-gnome`, `lxpolkit`). |
| **"modprobe: FATAL: Module dummy_hcd not found"** | O módulo de emulação USB não está presente no kernel da sua distro. | Instale o pacote de módulos extras do kernel ou habilite `CONFIG_USB_DUMMY_HCD=m`.|
| **Não é possível criar arquivos dentro do pendrive EXT4** | Problemas de permissão na raiz do sistema de arquivos. | O criador integrado ajusta as permissões automaticamente via `chown`/`chmod 777` na montagem inicial. Recrie a imagem pelo aplicativo. |
| **A imagem continua grande após apagar arquivos** | Os blocos deletados retêm dados residuais no sistema de arquivos da imagem. | Com a imagem desmontada no aplicativo, utilize o botão **`Otimizar`** para realizar a limpeza e o *hole-punching*. |
| **Imagem não monta no explorador de arquivos** | O arquivo `.img` não possui partição ou sistema de arquivos reconhecido.| Utilize o criador integrado para gerar imagens formatadas ou formate-a manualmente. |